use scode_app::{
    App, AppConfig, AppEvent, DirtyPolicy, DocHandle, EditOrigin, FindQuery, ProjectHandle,
    TrustDecision,
};
use scode_lsp::mock_server::{mock_args, mock_exe};
use scode_lsp::router::{Recipe, Recipes};
use scode_proto::{ByteRange, TextEdit};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static BYTES_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static SERIAL: Mutex<()> = Mutex::new(());

struct Counting;

#[global_allocator]
static GLOBAL: Counting = Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            BYTES_ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            if new_size > layout.size() {
                let grown = new_size - layout.size();
                BYTES_ALLOCATED.fetch_add(grown, Ordering::Relaxed);
            }
        }
        new_ptr
    }
}

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn bytes_snapshot() -> usize {
    BYTES_ALLOCATED.load(Ordering::Relaxed)
}

#[test]
fn mock_server_entry() {
    scode_lsp::mock_server::maybe_run_mock_server();
}

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("cache/tmp")))
        .unwrap_or_else(|| PathBuf::from("target/w31-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    storage: PathBuf,
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(&path, content).expect("write fixture file");
    path
}

fn plain_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("App::new")
}

fn mock_app(storage: &Path, record: &Path, script: &str) -> App {
    let mut recipe = Recipe::new("mock", &mock_exe().to_string_lossy(), &["rust"]);
    recipe.args = mock_args();
    recipe.env.insert("SCODE_MOCK_LSP".into(), script.into());
    recipe.env.insert(
        "SCODE_MOCK_RECORD".into(),
        record.to_string_lossy().into_owned().into_boxed_str(),
    );
    let mut recipes = Recipes::empty();
    recipes.upsert(recipe);
    App::new(AppConfig::with_storage_root(storage.to_path_buf()).with_recipes(recipes))
        .expect("App::new mock")
}

fn make_fixture(label: &str, files: &[(&str, String)]) -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix(label)
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("create project root");
    std::fs::create_dir_all(&storage).expect("create storage root");
    for (rel, content) in files {
        write_file(&root, rel, content);
    }
    Fixture {
        _dir: dir,
        root,
        storage,
    }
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

fn wait_index_complete(app: &App, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let batch = app.poll_events(Duration::from_millis(5));
        if batch
            .iter()
            .any(|ev| matches!(ev, AppEvent::IndexReady { complete: true, .. }))
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
    }
}

fn drain_events(app: &App, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut empties = 0u32;
    while Instant::now() < deadline {
        let batch = app.poll_events(Duration::from_millis(5));
        if batch.is_empty() {
            empties += 1;
            if empties >= 3 {
                return;
            }
        } else {
            empties = 0;
        }
    }
}

fn voluntary_switches_current_thread() -> Option<u64> {
    let link = std::fs::read_link("/proc/thread-self").ok()?;
    let tid = link
        .components()
        .next_back()?
        .as_os_str()
        .to_string_lossy()
        .parse::<u64>()
        .ok()?;
    let status = std::fs::read_to_string(format!("/proc/self/task/{tid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
            return rest.trim().parse::<u64>().ok();
        }
    }
    None
}

#[test]
fn w31_o1_document_edited_alloc_and_batch99_timing() {
    let _guard = serial();
    let text = text_10k();
    let fx = make_fixture("w31-o1-", &[("src/big.rs", text.clone())]);
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    let doc: DocHandle = app
        .open_document(project, &fx.root.join("src/big.rs"))
        .expect("open doc");
    assert!(
        wait_index_complete(&app, Duration::from_secs(30)),
        "index completes"
    );
    let edit_byte = text.find("value = 5000").expect("edit site");
    let mut other = text.clone();
    let orig = other.as_bytes()[edit_byte];
    let repl = if orig == b'a' { "b" } else { "a" };
    other.replace_range(edit_byte..edit_byte + 1, repl);
    let variants = [text.clone(), other];
    let mut tog = false;
    for _ in 0..3 {
        tog = !tog;
        app.document_edited(doc, &variants[usize::from(tog)])
            .expect("warm edit");
    }
    let before = bytes_snapshot();
    tog = !tog;
    app.document_edited(doc, &variants[usize::from(tog)])
        .expect("edit");
    let allocated = bytes_snapshot().saturating_sub(before);
    assert!(
        allocated < 900_000,
        "w31 A-O1 regression: document_edited 1-char on 10k-line doc allocated {allocated} bytes (bound 900000)"
    );
    if !cfg!(debug_assertions) {
        let mut batch: Vec<TextEdit> = Vec::new();
        let mut off = 0u32;
        for (idx, line) in text.lines().enumerate() {
            if idx % 100 == 0 && idx > 0 {
                batch.push(TextEdit {
                    start_utf16: off,
                    end_utf16: off + 1,
                    new_text: "F".into(),
                });
            }
            off += u32::try_from(line.len()).expect("line len") + 1;
        }
        assert_eq!(batch.len(), 99);
        tog = !tog;
        app.document_edited(doc, &variants[usize::from(tog)])
            .expect("reset edit");
        let started = Instant::now();
        let applied = app
            .apply_edits(doc, &batch, EditOrigin::Programmatic)
            .expect("apply batch");
        let elapsed = started.elapsed();
        assert_eq!(applied.len(), 99);
        assert!(
            elapsed < Duration::from_millis(10),
            "w31 A-O1 regression: 99-edit batch took {elapsed:?} (bound 10ms; brief target after <=5ms)"
        );
    }
}

#[test]
fn w31_o2_find_ranges_and_timing() {
    let _guard = serial();
    let mut cjk = String::new();
    let mut expected: Vec<(u32, u32)> = Vec::new();
    let mut utf16_pos: u32 = 0;
    for _ in 0..10_000 {
        cjk.push('\u{3042}');
        for _ in 0..99 {
            cjk.push('\u{3042}');
        }
        cjk.push_str("needle");
        expected.push((utf16_pos + 100, utf16_pos + 106));
        utf16_pos += 106;
        cjk.push('\n');
        utf16_pos += 1;
        for _ in 0..100 {
            cjk.push('\u{1f600}');
        }
        utf16_pos += 200;
    }
    let fx = make_fixture(
        "w31-o2-",
        &[
            ("cjk.txt", cjk.clone()),
            (
                "multi.txt",
                "alpha needle beta\ngamma \u{65e5}\u{672c} needle\nsecond needle line\n"
                    .to_string(),
            ),
        ],
    );
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    let multi: DocHandle = app
        .open_document(project, &fx.root.join("multi.txt"))
        .expect("open multi");
    let multi_matches = app
        .find_in_document(multi, &FindQuery::literal("needle"))
        .expect("find multi");
    assert_eq!(multi_matches.len(), 3, "multi-line needle count");
    assert_eq!(multi_matches[0].range.start, 6);
    assert_eq!(multi_matches[0].line_col.start.line, 0);
    assert_eq!(multi_matches[0].line_col.start.column_utf16, 6);
    assert_eq!(multi_matches[1].line_col.start.line, 1);
    assert_eq!(multi_matches[2].line_col.start.line, 2);
    let doc: DocHandle = app
        .open_document(project, &fx.root.join("cjk.txt"))
        .expect("open cjk");
    let query = FindQuery::literal("needle");
    let warm = app.find_in_document(doc, &query).expect("find cjk warm");
    assert_eq!(warm.len(), expected.len(), "cjk match count");
    for (m, (s, e)) in warm.iter().zip(expected.iter()) {
        assert_eq!((m.range.start, m.range.end), (*s, *e), "cjk utf16 range");
        assert_eq!(m.matched_text.as_ref(), "needle");
    }
    if !cfg!(debug_assertions) {
        let mut best = Duration::MAX;
        for _ in 0..3 {
            let started = Instant::now();
            let timed = app.find_in_document(doc, &query).expect("find cjk timed");
            best = best.min(started.elapsed());
            assert_eq!(timed.len(), expected.len());
        }
        assert!(
            best < Duration::from_millis(12),
            "w31 A-O2 regression: find_in_document on CJK doc best {best:?} (bound 12ms)"
        );
    }
}

#[test]
fn w31_o3_clean_save_allocations() {
    let _guard = serial();
    let text = text_10k();
    let fx = make_fixture("w31-o3-", &[("src/big.rs", text.clone())]);
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    let doc: DocHandle = app
        .open_document(project, &fx.root.join("src/big.rs"))
        .expect("open doc");
    assert!(
        wait_index_complete(&app, Duration::from_secs(30)),
        "index completes"
    );
    app.save_document(doc).expect("warm clean save");
    let before = bytes_snapshot();
    app.save_document(doc).expect("clean save");
    let allocated = bytes_snapshot().saturating_sub(before);
    assert!(
        allocated < 3_500_000,
        "w31 A-O3 regression: clean save allocated {allocated} bytes (bound 3500000)"
    );
    let mut edited = text.clone();
    let at = edited.find("value = 7").expect("edit site");
    edited.replace_range(at..at + 1, "V");
    app.document_edited(doc, &edited).expect("dirty edit");
    app.save_document(doc).expect("dirty save");
    let on_disk = std::fs::read_to_string(fx.root.join("src/big.rs")).expect("read saved");
    assert_eq!(on_disk, edited, "dirty save writes edited text");
    let backups_root = fx.storage.join("backups");
    let mut backup_files = 0usize;
    if backups_root.exists() {
        let mut stack = vec![backups_root];
        while let Some(dir) = stack.pop() {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else {
                        backup_files += 1;
                    }
                }
            }
        }
    }
    assert!(backup_files >= 1, "dirty save must keep a pre-write backup");
}

#[test]
fn w31_o4_poll_idle_voluntary_switches() {
    let _guard = serial();
    let fx = make_fixture("w31-o4-", &[("a.rs", "fn a() {}\n".to_string())]);
    let app = plain_app(&fx.storage);
    let _project: ProjectHandle = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    assert!(
        wait_index_complete(&app, Duration::from_secs(30)),
        "index completes"
    );
    drain_events(&app, Duration::from_secs(5));
    let mut min_zero = Duration::MAX;
    for _ in 0..20 {
        let started = Instant::now();
        let _ = app.poll_events(Duration::ZERO);
        min_zero = min_zero.min(started.elapsed());
    }
    assert!(
        min_zero < Duration::from_millis(1),
        "w31 A-O4 regression: poll_events(0) min took {min_zero:?} (bound 1ms)"
    );
    #[cfg(target_os = "linux")]
    {
        let before = voluntary_switches_current_thread().expect("voluntary switches");
        let started = Instant::now();
        let events = app.poll_events(Duration::from_secs(2));
        let elapsed = started.elapsed();
        let after = voluntary_switches_current_thread().expect("voluntary switches");
        let delta = after.saturating_sub(before);
        assert!(events.is_empty(), "idle poll returned {events:?}");
        assert!(
            elapsed >= Duration::from_millis(1900),
            "idle poll returned early after {elapsed:?}"
        );
        assert!(
            delta <= 10,
            "w31 A-O4 regression: voluntary context switches over 2s idle poll window: {delta} (bound 10; pre-fix 3ms sleep loop ~600)"
        );
    }
}

#[test]
fn w31_l6_first_index_ready_is_ignore_engine() {
    let _guard = serial();
    let dir = tempfile::Builder::new()
        .prefix("w31-l6-")
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let root = dir.path().join("proj");
    let storage = dir.path().join("storage");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&storage).expect("storage");
    for d in 0..20 {
        for m in 0..10 {
            let sub = root.join(format!("pkg{d}/mod{m}"));
            std::fs::create_dir_all(&sub).expect("fixture dirs");
            for f in 0..100 {
                std::fs::write(sub.join(format!("m{f}.rs")), "// fixture\n").expect("fixture file");
            }
        }
    }
    let app = plain_app(&storage);
    let started = Instant::now();
    let project = app
        .open_project(&root, TrustDecision::Untrusted)
        .expect("open project");
    let mut first_engine: Option<scode_index::EngineId> = None;
    let mut first_elapsed = Duration::ZERO;
    let mut first_files = 0usize;
    let deadline = Instant::now() + Duration::from_secs(30);
    while first_engine.is_none() {
        let batch = app.poll_events(Duration::from_millis(1));
        for ev in &batch {
            if let AppEvent::IndexReady {
                complete: false,
                files,
                engine,
                ..
            } = ev
            {
                first_engine = Some(*engine);
                first_elapsed = started.elapsed();
                first_files = *files;
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "no partial IndexReady within 30s"
        );
    }
    assert_eq!(
        first_engine,
        Some(scode_index::EngineId::Ignore),
        "w31 A-L6 regression: first IndexReady (files={first_files}) reported {:?} after {first_elapsed:?}; ignore placeholder must publish first rows",
        first_engine
    );
    assert!(
        wait_index_complete(&app, Duration::from_secs(60)),
        "index completes"
    );
    let hits = app.quick_open(project, "m0 rs", 20).expect("quick open");
    assert!(!hits.is_empty(), "quick_open returns rows after completion");
    let swap_deadline = Instant::now() + Duration::from_secs(60);
    let mut swapped = false;
    while Instant::now() < swap_deadline {
        let hits = app
            .quick_open(project, "m0 rs", 20)
            .expect("quick open swap");
        if hits
            .iter()
            .any(|h| h.source == scode_index::MatchSource::Fff)
        {
            swapped = true;
            break;
        }
        let _ = app.poll_events(Duration::from_millis(5));
    }
    assert!(
        swapped,
        "index never swapped to fff engine (quick_open source stayed ignore)"
    );
}

#[test]
fn w31_b2_second_folds_call_fast() {
    let _guard = serial();
    let mut text = String::new();
    for i in 0..2_000 {
        text.push_str(&format!(
            "fn function_{i}() {{\n    let value = {i};\n    value\n}}\n"
        ));
    }
    let original_text = text.clone();
    let fx = make_fixture("w31-b2-", &[("src/big.rs", text)]);
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    let doc: DocHandle = app
        .open_document(project, &fx.root.join("src/big.rs"))
        .expect("open doc");
    let first = app.folds(doc).expect("first folds");
    assert!(!first.is_empty(), "fixture must produce folds");
    let quarter = first.len() / 4;
    let viewport = ByteRange {
        start: first[quarter].start,
        end: first[first.len() - quarter - 1].end,
    };
    let expected_in: Vec<ByteRange> = first
        .iter()
        .copied()
        .filter(|r| r.start < viewport.end && viewport.start < r.end)
        .collect();
    assert!(
        app.folds_in(doc, viewport).expect("folds_in viewport") == expected_in,
        "folds_in must return the cached full folds clipped to the range"
    );
    assert!(
        app.folds_in(
            doc,
            ByteRange {
                start: viewport.start,
                end: viewport.start
            }
        )
        .expect("folds_in empty")
        .is_empty(),
        "folds_in empty range must be empty"
    );
    let mut appended = original_text.clone();
    appended.push_str("fn extra_function() {\n    1\n}\n");
    app.document_edited(doc, &appended).expect("append edit");
    let after_edit = app.folds(doc).expect("folds after edit");
    assert_eq!(
        after_edit.len(),
        first.len() + 1,
        "w31 A-B2 regression: folds cache served stale ranges after edit (len {} vs first {})",
        after_edit.len(),
        first.len()
    );
    if !cfg!(debug_assertions) {
        let mut best = Duration::MAX;
        for _ in 0..3 {
            let started = Instant::now();
            let again = app.folds(doc).expect("second folds");
            best = best.min(started.elapsed());
            assert!(
                again.len() == first.len() + 1 && again[..first.len()] == first[..],
                "cached folds after append must extend the first walk by one range"
            );
        }
        assert!(
            best < Duration::from_millis(1),
            "w31 A-B2 regression: second folds call best {best:?} (bound 1ms; brief target <=0.1ms)"
        );
        let mut best_in = Duration::MAX;
        for _ in 0..3 {
            let started = Instant::now();
            let again_in = app.folds_in(doc, viewport).expect("second folds_in");
            best_in = best_in.min(started.elapsed());
            assert_eq!(again_in.len(), expected_in.len());
        }
        assert!(
            best_in < Duration::from_millis(1),
            "w31 A-B2 regression: folds_in viewport best {best_in:?} (bound 1ms)"
        );
    } else {
        let again = app.folds(doc).expect("second folds");
        assert!(
            again.len() == first.len() + 1 && again[..first.len()] == first[..],
            "cached folds after append must extend the first walk by one range"
        );
    }
}

#[test]
fn w31_o6_session_writes_during_rapid_opens() {
    let _guard = serial();
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..20 {
        files.push((format!("doc{i:02}.rs"), format!("fn doc{i}() {{}}\n")));
    }
    let file_refs: Vec<(&str, String)> =
        files.iter().map(|(n, c)| (n.as_str(), c.clone())).collect();
    let fx = make_fixture("w31-o6-", &file_refs);
    let app = plain_app(&fx.storage);
    let project = app
        .open_project(&fx.root, TrustDecision::Untrusted)
        .expect("open project");
    let started = Instant::now();
    for i in 0..20 {
        app.open_document(project, &fx.root.join(format!("doc{i:02}.rs")))
            .expect("open doc");
    }
    let elapsed = started.elapsed();
    let sessions_dir = fx.storage.join("sessions");
    let mut session_text = String::new();
    for entry in std::fs::read_dir(&sessions_dir)
        .expect("sessions dir")
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") {
            session_text = std::fs::read_to_string(&path).expect("read session");
            break;
        }
    }
    assert!(
        !session_text.is_empty(),
        "session file must exist after opens"
    );
    let mut distinct = 0usize;
    for i in 0..20 {
        if session_text.contains(&format!("doc{i:02}.rs")) {
            distinct += 1;
        }
    }
    assert!(
        distinct <= 3,
        "w31 A-O6 regression: session file lists {distinct} distinct tabs after 20 rapid opens in {elapsed:?} (bound 3; pre-fix one write per open lists all 20)"
    );
    app.close_project(project, DirtyPolicy::Discard)
        .expect("close project flushes session");
    let mut after_text = String::new();
    for entry in std::fs::read_dir(&sessions_dir)
        .expect("sessions dir")
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") {
            after_text = std::fs::read_to_string(&path).expect("read session after close");
            break;
        }
    }
    let mut distinct_after = 0usize;
    for i in 0..20 {
        if after_text.contains(&format!("doc{i:02}.rs")) {
            distinct_after += 1;
        }
    }
    assert_eq!(
        distinct_after, 20,
        "close_project must flush all tabs to session"
    );
}

#[test]
fn w31_u6_revoke_trust_first_publish_emitted() {
    let _guard = serial();
    let fx = make_fixture("w31-u6-", &[("main.rs", "fn main() {}\n".to_string())]);
    let record = fx.storage.join("record.txt");
    let app = mock_app(&fx.storage, &record, "default");
    let project = app
        .open_project(&fx.root, TrustDecision::Trusted)
        .expect("open trusted");
    let doc: DocHandle = app
        .open_document(project, &fx.root.join("main.rs"))
        .expect("open doc");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_first = false;
    let mut last_diag_event = Instant::now();
    loop {
        let batch = app.poll_events(Duration::from_millis(50));
        if batch.iter().any(|ev| {
            matches!(
                ev,
                AppEvent::DiagnosticsUpdated { doc: d, .. } if *d == doc
            )
        }) {
            saw_first = true;
            last_diag_event = Instant::now();
        }
        if saw_first
            && !app.diagnostics(doc).is_empty()
            && last_diag_event.elapsed() > Duration::from_millis(400)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "w31 U6 setup: first DiagnosticsUpdated never arrived (saw_first={saw_first})"
        );
    }
    app.revoke_trust(&fx.root).expect("revoke trust");
    app.trust(&fx.root, false).expect("re-trust");
    let publish_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !app.diagnostics(doc).is_empty() {
            break;
        }
        assert!(
            Instant::now() < publish_deadline,
            "w31 U6 setup: fresh client publish never reached the diagnostics store"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(400));
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_second = false;
    while Instant::now() < deadline {
        let batch = app.poll_events(Duration::from_millis(50));
        if batch.iter().any(|ev| {
            matches!(
                ev,
                AppEvent::DiagnosticsUpdated {
                    doc: d,
                    generation,
                    diagnostics,
                    ..
                } if *d == doc && *generation >= 1 && !diagnostics.is_empty()
            )
        }) {
            saw_second = true;
            break;
        }
    }
    assert!(
        saw_second,
        "w31 U6 regression: fresh client first publish after revoke->trust delivered no DiagnosticsUpdated (generation suppressed)"
    );
}
