
use scode_app::{App, AppConfig, DirtyPolicy, ListOpts, SettingsPatch, TabState, TrustDecision, TrustState};
use scode_proto::{ErrorCode, LineCol};
use scode_search::{CancelToken, FileMatch, TextQuery};
use scode_workspace::{Encoding, Eol};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Fx {
    base: PathBuf,
    root: PathBuf,
    storage: PathBuf,
}

fn fixture(label: &str, files: &[(&str, &str)]) -> Fx {
    let tmp = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let base = tmp.join(format!("w40-{label}-{}-{nanos}", std::process::id()));
    let root = base.join("proj");
    let storage = base.join("storage");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    for (rel, content) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
    }
    Fx { base, root, storage }
}

fn new_app(storage: &Path) -> App {
    App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("app")
}

fn check(failures: &mut Vec<String>, name: &str, ok: bool, detail: String) {
    println!("{} {name} {detail}", if ok { "PASS" } else { "FAIL" });
    if !ok {
        failures.push(name.to_string());
    }
}

fn wait_index_complete(app: &App, project: scode_app::ProjectHandle) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        for ev in app.poll_events(Duration::from_millis(50)) {
            if matches!(ev, scode_app::AppEvent::IndexReady { project: p, complete: true, .. } if p == project) {
                return;
            }
        }
    }
}

fn collect_streamed(app: &App, handle: scode_app::SearchHandle, timeout: Duration) -> (Vec<FileMatch>, bool) {
    let deadline = Instant::now() + timeout;
    let mut rows = Vec::new();
    while Instant::now() < deadline {
        for ev in app.poll_events(Duration::from_millis(100)) {
            if let scode_app::AppEvent::SearchRows { handle: h, rows: r, done } = ev {
                if h.0 == handle.0 {
                    rows.extend(r);
                    if done {
                        return (rows, true);
                    }
                }
            }
        }
    }
    (rows, false)
}

fn trust_settings_section(failures: &mut Vec<String>) {
    let fx = fixture("trust", &[("a.rs", "fn a() {}\n")]);
    let app = new_app(&fx.storage);
    let project = app.open_project(&fx.root, TrustDecision::Untrusted).expect("open");
    let ts0 = app.trust_state(&fx.root);
    check(failures, "trust_state-after-explicit-untrusted-open", matches!(ts0, TrustState::Untrusted), format!("trust_state={ts0:?}"));
    let r = app.update_settings(SettingsPatch { lsp_enabled: Some(true), ..Default::default() });
    let ts1 = app.trust_state(&fx.root);
    check(failures, "settings-lsp-enabled-true-does-not-grant-trust", r.is_ok() && !matches!(ts1, TrustState::Trusted { .. }), format!("update={r:?} trust_state={ts1:?}"));
    app.revoke_trust(&fx.root).expect("revoke");
    let ts2 = app.trust_state(&fx.root);
    check(failures, "trust_state-after-revoke", matches!(ts2, TrustState::Untrusted), format!("trust_state={ts2:?} caps_lsp={}", app.capabilities(&fx.root).lsp));
    let r2 = app.update_settings(SettingsPatch { lsp_enabled: Some(true), ..Default::default() });
    let ts3 = app.trust_state(&fx.root);
    check(failures, "settings-true-after-revoke-does-not-retrust", r2.is_ok() && !matches!(ts3, TrustState::Trusted { .. }), format!("update={r2:?} trust_state={ts3:?}"));
    let before = app.settings();
    let bad = app.update_settings(SettingsPatch { tab_size: Some(7), default_eol: Some("bogus".to_string()), ..Default::default() });
    let after = app.settings();
    check(failures, "invalid-settings-patch-applies-nothing", bad.is_err() && after.tab_size == before.tab_size && after.default_eol == before.default_eol, format!("result={bad:?} tab {}->{} eol {}->{}", before.tab_size, after.tab_size, before.default_eol, after.default_eol));
}

fn save_as_read_only_section(failures: &mut Vec<String>) {
    let fx = fixture("ro", &[("doc.txt", "outside\n")]);
    let outside = fx.base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let doc_path = outside.join("doc.txt");
    std::fs::write(&doc_path, "outside\n").unwrap();
    let sibling = outside.join("sibling.txt");
    std::fs::write(&sibling, "ORIGINAL\n").unwrap();
    let fresh = outside.join("fresh.txt");
    let app = new_app(&fx.storage);
    let rodoc = app.open_document_read_only(&doc_path).expect("ro open");
    let project = app.document(rodoc).expect("info").project;
    app.document_edited(rodoc, "outside\nedited\n").expect("buffer edit");
    let save_err = app.save_document(rodoc).map_err(|e| e.code);
    check(failures, "readonly-save-refused-control", save_err == Err(ErrorCode::Permission), format!("save_document={save_err:?}"));
    let sa = app.save_as(project, rodoc, &sibling, true).map_err(|e| e.code);
    let sibling_now = std::fs::read_to_string(&sibling).unwrap_or_default();
    let sa2 = app.save_as(project, rodoc, &fresh, false).map_err(|e| e.code);
    let fresh_now = std::fs::read_to_string(&fresh).unwrap_or_else(|_| "<missing>".to_string());
    check(failures, "readonly-save-as-refused", sa == Err(ErrorCode::Permission) && sa2 == Err(ErrorCode::Permission), format!("save_as_overwrite={sa:?} sibling_now={sibling_now:?} save_as_fresh={sa2:?} fresh_now={fresh_now:?}"));
}

fn main_section(failures: &mut Vec<String>) {
    let fx = fixture("main", &[("main.rs", "fn main() {}\n"), ("conv.txt", "a\u{1f600}b\nsecond\n")]);
    std::fs::write(fx.root.join("crlf.txt"), b"a\r\nb\r\n").unwrap();
    std::fs::write(fx.root.join("ignored.log"), "log\n").unwrap();
    std::fs::write(fx.root.join(".gitignore"), "ignored.log\n").unwrap();
    std::fs::write(fx.root.join(".hidden.txt"), "h\n").unwrap();
    std::fs::create_dir_all(fx.root.join("target")).unwrap();
    std::fs::write(fx.root.join("target/x.txt"), "x\n").unwrap();
    std::fs::write(fx.root.join("gone.txt"), "gone\n").unwrap();
    let app = new_app(&fx.storage);
    let project = app.open_project(&fx.root, TrustDecision::Untrusted).expect("open");
    let crlf_doc = app.open_document(project, &fx.root.join("crlf.txt")).expect("open crlf");
    let eol_before = app.document(crlf_doc).expect("info").eol;
    let reopened = app.reopen_with_encoding(project, crlf_doc, Encoding::Utf8);
    let eol_after = app.document(crlf_doc).map(|i| i.eol);
    let saved = app.save_document(crlf_doc).map_err(|e| e.code);
    let bytes_after = std::fs::read(fx.root.join("crlf.txt")).unwrap_or_default();
    check(failures, "reopen-utf8-keeps-crlf-eol", reopened.is_ok() && eol_before == Eol::Crlf && eol_after == Ok(Eol::Crlf) && bytes_after == b"a\r\nb\r\n", format!("reopened={reopened:?} eol_before={eol_before:?} eol_after={eol_after:?} saved={saved:?} bytes_after={bytes_after:?}"));
    let rs_doc = app.open_document(project, &fx.root.join("main.rs")).expect("open rs");
    let set_ok = app.set_language(project, rs_doc, "rust");
    let override_before = app.tab_state(rs_doc).map(|t| t.language_override);
    let set_bad = app.set_language(project, rs_doc, "klingon").map_err(|e| e.code);
    let override_after = app.tab_state(rs_doc).map(|t| t.language_override);
    check(failures, "set-language-unknown-keeps-previous-override", set_ok.is_ok() && override_before == Ok(Some("rust".to_string())) && set_bad == Err(ErrorCode::Parse) && override_after == Ok(Some("rust".to_string())), format!("set_rust={set_ok:?} set_klingon={set_bad:?} override_before={override_before:?} override_after={override_after:?}"));
    let conv = app.open_document(project, &fx.root.join("conv.txt")).expect("open conv");
    let len16 = app.document(conv).expect("info").len_utf16;
    let split = app.utf16_to_byte(conv, 2).map_err(|e| e.code);
    let midchar = app.byte_to_utf16(conv, 2).map_err(|e| e.code);
    let past_line = app.line_col_to_utf16(conv, LineCol::new(9, 0)).map_err(|e| e.code);
    let end_ok = app.utf16_to_byte(conv, len16);
    check(failures, "converters-error-arms-control", split == Err(ErrorCode::Parse) && midchar == Err(ErrorCode::Parse) && past_line == Err(ErrorCode::Parse) && end_ok.is_ok(), format!("split_pair={split:?} mid_char={midchar:?} past_line={past_line:?} end_ok={end_ok:?} len16={len16}"));
    let entries = app.list_dir(project, &fx.root, &ListOpts { show_hidden: false, use_ignore_rules: true });
    let names: Vec<String> = entries.as_ref().map(|v| v.iter().map(|e| e.name.clone()).collect()).unwrap_or_default();
    let has_ignored = names.iter().any(|n| n == "ignored.log");
    let has_hidden = names.iter().any(|n| n == ".hidden.txt");
    let has_target = names.iter().any(|n| n == "target");
    check(failures, "list-dir-respects-gitignore", entries.is_ok() && !has_ignored, format!("entries={entries:?} names={names:?}"));
    check(failures, "list-dir-hidden-and-default-ignores-control", !has_hidden && !has_target, format!("has_hidden={has_hidden} has_target={has_target}"));
    let missing_dir = app.list_dir(project, &fx.root.join("nope"), &ListOpts::default()).map_err(|e| e.code);
    check(failures, "list-dir-missing-is-not-found", missing_dir == Err(ErrorCode::NotFound), format!("missing_dir={missing_dir:?}"));
    let gone_doc = app.open_document(project, &fx.root.join("gone.txt")).expect("open gone");
    std::fs::remove_file(fx.root.join("gone.txt")).unwrap();
    let disk_err = app.disk_text(project, gone_doc).map_err(|e| e.code);
    check(failures, "disk-text-missing-is-not-found", disk_err == Err(ErrorCode::NotFound), format!("disk_text={disk_err:?}"));
}

fn ro_permanence_section(failures: &mut Vec<String>) {
    let fx = fixture("roperm", &[("e.rs", "fn e() {}\n")]);
    let path = fx.root.join("e.rs");
    let app = new_app(&fx.storage);
    let project = app.open_project(&fx.root, TrustDecision::Untrusted).expect("open");
    let doc = app.open_document(project, &path).expect("open");
    let ro_before = app.document(doc).expect("info").read_only;
    let same = app.open_document_read_only(&path);
    let ro_after = app.document(doc).expect("info").read_only;
    check(failures, "ro-open-does-not-mutate-editable-doc", same == Ok(doc) && !ro_before && !ro_after, format!("ro_open={same:?} before={ro_before} after={ro_after}"));
    app.document_edited(doc, "fn e() { let x = 1; }\n").expect("edit");
    let save1 = app.save_document(doc).map_err(|e| e.code);
    app.close_document(project, doc, DirtyPolicy::Discard).expect("close");
    let doc2 = app.open_document(project, &path).expect("reopen");
    let ro_reopen = app.document(doc2).expect("info").read_only;
    app.document_edited(doc2, "fn e() { let y = 2; }\n").expect("edit2");
    let save2 = app.save_document(doc2).map_err(|e| e.code);
    check(failures, "ro-flag-clears-after-close-and-normal-reopen", !ro_reopen && save2.is_ok(), format!("save_after_ro_mutation={save1:?} reopened_read_only={ro_reopen} save_after_reopen={save2:?}"));
}

fn restore_override_section(failures: &mut Vec<String>) {
    let fx = fixture("restore", &[("main.rs", "fn main() {}\n")]);
    let app = new_app(&fx.storage);
    let project = app.open_project(&fx.root, TrustDecision::Untrusted).expect("open");
    let doc = app.open_document(project, &fx.root.join("main.rs")).expect("open doc");
    let set_tab = app.set_tab_state(project, doc, TabState { language_override: Some("klingon".to_string()), ..Default::default() });
    app.close_project(project, DirtyPolicy::Discard).expect("close project");
    let project2 = app.open_project(&fx.root, TrustDecision::UseStored).expect("reopen project");
    let docs = app.documents(project2);
    let found = docs.iter().find(|d| d.path == fx.root.join("main.rs"));
    let lang = found.and_then(|d| d.language.clone());
    let override_restored = found.map(|d| d.tab_state.language_override.clone());
    check(failures, "restore-does-not-apply-unvalidated-tab-override", set_tab.is_ok() && lang.as_deref() != Some("klingon"), format!("set_tab={set_tab:?} restored_language={lang:?} restored_override={override_restored:?}"));
}

fn streamed_section(failures: &mut Vec<String>) {
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..300 {
        let mut content = String::new();
        for j in 0..60 {
            content.push_str(&format!("needle line {i} {j}\n"));
        }
        files.push((format!("f{i:04}.txt"), content));
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let fx = fixture("stream", &refs);
    let app = new_app(&fx.storage);
    let project = app.open_project(&fx.root, TrustDecision::Untrusted).expect("open");
    wait_index_complete(&app, project);
    let dirty_doc = app.open_document(project, &fx.root.join("f0000.txt")).expect("open dirty");
    let mut dirty_text = std::fs::read_to_string(fx.root.join("f0000.txt")).unwrap();
    dirty_text.push_str("needle dirty buffer line\n");
    app.document_edited(dirty_doc, &dirty_text).expect("dirty edit");
    let query = TextQuery { pattern: "needle".to_string(), max_results: 100_000, ..Default::default() };
    let batch = app.search_workspace(project, &query, CancelToken::new()).expect("batch");
    let handle = app.search_workspace_streamed(project, &query).expect("streamed");
    let (rows, done) = collect_streamed(&app, handle, Duration::from_secs(30));
    check(failures, "streamed-equals-batch-with-dirty-doc", done && rows == batch.matches, format!("done={done} streamed={} batch={} equal={}", rows.len(), batch.matches.len(), rows == batch.matches));
    let handle2 = app.search_workspace_streamed(project, &query).expect("streamed2");
    app.close_project(project, DirtyPolicy::Discard).expect("close");
    let mut saw_done2 = false;
    let mut saw_rows2 = 0usize;
    for _ in 0..10 {
        for ev in app.poll_events(Duration::from_millis(100)) {
            if let scode_app::AppEvent::SearchRows { handle: h, rows: r, done } = ev {
                if h.0 == handle2.0 {
                    saw_rows2 += r.len();
                    if done {
                        saw_done2 = true;
                    }
                }
            }
        }
    }
    let cancel_after = app.cancel_search(handle2);
    check(failures, "close-project-delivers-streamed-terminal-done", saw_done2, format!("saw_done={saw_done2} rows_after_close={saw_rows2} cancel_after_close={cancel_after}"));
}

fn main() {
    let mut failures: Vec<String> = Vec::new();
    trust_settings_section(&mut failures);
    save_as_read_only_section(&mut failures);
    main_section(&mut failures);
    ro_permanence_section(&mut failures);
    restore_override_section(&mut failures);
    streamed_section(&mut failures);
    println!("FAILURES {} {:?}", failures.len(), failures);
    std::process::exit(if failures.is_empty() { 0 } else { 1 });
}
