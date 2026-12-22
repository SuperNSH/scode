
use scode_app::{App, AppConfig, ConflictResolution, DirtyPolicy, ListOpts, ProjectHandle, SearchHandle, SettingsPatch, TabState, TrustDecision, TrustState};
use scode_proto::ErrorCode;
use scode_search::{CancelToken, TextQuery};
use scode_workspace::{Encoding, Eol};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Fx { base: PathBuf, root: PathBuf, storage: PathBuf }

fn fixture(label: &str) -> Fx {
    let tmp = std::env::var_os("TMPDIR").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap()).join("cache/tmp"));
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let base = tmp.join(format!("w45-{label}-{}-{nanos}", std::process::id()));
    let root = base.join("proj");
    let storage = base.join("storage");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    Fx { base, root, storage }
}

fn write_bytes(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

fn write_text(root: &Path, rel: &str, text: &str) -> PathBuf { write_bytes(root, rel, text.as_bytes()) }

fn new_app(storage: &Path) -> App { App::new(AppConfig::with_storage_root(storage.to_path_buf())).expect("app") }

fn check(failures: &mut Vec<String>, name: &str, ok: bool, detail: String) {
    println!("{} {name} {detail}", if ok { "PASS" } else { "FAIL" });
    if !ok { failures.push(name.to_string()); }
}

fn open_untrusted(app: &App, root: &Path) -> ProjectHandle { app.open_project(root, TrustDecision::Untrusted).expect("open untrusted") }

fn wait_index_complete(app: &App, project: ProjectHandle) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        for ev in app.poll_events(Duration::from_millis(50)) {
            if matches!(ev, scode_app::AppEvent::IndexReady { project: p, complete: true, .. } if p == project) { return; }
        }
    }
}

fn collect_streamed(app: &App, handle: SearchHandle, timeout: Duration) -> (usize, bool) {
    let deadline = Instant::now() + timeout;
    let mut rows = 0usize;
    while Instant::now() < deadline {
        for ev in app.poll_events(Duration::from_millis(100)) {
            if let scode_app::AppEvent::SearchRows { handle: h, rows: r, done } = ev {
                if h == handle { rows += r.len(); if done { return (rows, true); } }
            }
        }
    }
    (rows, false)
}

fn stream_fixture(label: &str, files: usize, lines: usize) -> Fx {
    let fx = fixture(label);
    for i in 0..files {
        let mut content = String::new();
        for j in 0..lines { content.push_str(&format!("needle line {i} {j}\n")); }
        write_text(&fx.root, &format!("f{i:04}.txt"), &content);
    }
    fx
}


fn collect_two_streamed(app: &App, ha: SearchHandle, hb: SearchHandle, timeout: Duration) -> (bool, bool) {
    let deadline = Instant::now() + timeout;
    let (mut done_a, mut done_b) = (false, false);
    while Instant::now() < deadline && !(done_a && done_b) {
        for ev in app.poll_events(Duration::from_millis(100)) {
            if let scode_app::AppEvent::SearchRows { handle: h, done, .. } = ev {
                if h == ha && done { done_a = true; }
                if h == hb && done { done_b = true; }
            }
        }
    }
    (done_a, done_b)
}

fn needle_query() -> TextQuery { TextQuery { pattern: "needle".to_string(), max_results: 100_000, ..Default::default() } }

fn regression_trust(failures: &mut Vec<String>) {
    let fx = fixture("reg-trust");
    write_text(&fx.root, "a.rs", "fn a() {}\n");
    let app = new_app(&fx.storage);
    let _project = open_untrusted(&app, &fx.root);
    let ts = app.trust_state(&fx.root);
    check(failures, "reg-w40-02-trust-state-after-explicit-untrusted-open", ts == TrustState::Untrusted, format!("trust_state={ts:?}"));
    let r = app.update_settings(SettingsPatch { lsp_enabled: Some(true), ..Default::default() });
    let ts2 = app.trust_state(&fx.root);
    check(failures, "reg-w40-01-settings-true-does-not-grant-trust", r.is_ok() && ts2 == TrustState::Untrusted && !app.capabilities(&fx.root).lsp, format!("update={r:?} trust_state={ts2:?} caps_lsp={}", app.capabilities(&fx.root).lsp));
    app.revoke_trust(&fx.root).expect("revoke");
    let r2 = app.update_settings(SettingsPatch { lsp_enabled: Some(true), ..Default::default() });
    let ts3 = app.trust_state(&fx.root);
    check(failures, "reg-w40-01-02-settings-true-after-revoke-does-not-retrust", r2.is_ok() && ts3 == TrustState::Untrusted && !app.capabilities(&fx.root).lsp, format!("update={r2:?} trust_state={ts3:?} caps_lsp={}", app.capabilities(&fx.root).lsp));
    let trust_r = app.trust(&fx.root, false);
    let ts4 = app.trust_state(&fx.root);
    app.revoke_trust(&fx.root).expect("revoke2");
    let ts5 = app.trust_state(&fx.root);
    check(failures, "reg-w40-02-trust-then-revoke-states", trust_r.is_ok() && matches!(ts4, TrustState::Trusted { .. }) && ts5 == TrustState::Untrusted, format!("trust={trust_r:?} after_trust={ts4:?} after_revoke={ts5:?}"));
}

fn attack_trust_indirect(failures: &mut Vec<String>) {
    let fx = fixture("atk-trust-fresh");
    write_text(&fx.root, "a.rs", "fn a() {}\n");
    let app = new_app(&fx.storage);
    app.update_settings(SettingsPatch { lsp_enabled: Some(true), ..Default::default() }).expect("settings true no projects");
    let ts0 = app.trust_state(&fx.root);
    let _p = app.open_project(&fx.root, TrustDecision::UseStored).expect("open use-stored");
    let ts1 = app.trust_state(&fx.root);
    check(failures, "attack-trust-settings-true-with-no-projects-then-use-stored-stays-undecided", ts0 == TrustState::Undecided && ts1 == TrustState::Undecided && !app.capabilities(&fx.root).lsp, format!("before_open={ts0:?} after_open={ts1:?} caps_lsp={}", app.capabilities(&fx.root).lsp));
    let fx2 = fixture("atk-trust-invalid-patch");
    write_text(&fx2.root, "a.rs", "fn a() {}\n");
    let app2 = new_app(&fx2.storage);
    let _p2 = open_untrusted(&app2, &fx2.root);
    app2.update_settings(SettingsPatch { lsp_enabled: Some(false), ..Default::default() }).expect("disable lsp");
    let bad = app2.update_settings(SettingsPatch { lsp_enabled: Some(true), default_eol: Some("bogus".to_string()), ..Default::default() });
    let ts = app2.trust_state(&fx2.root);
    check(failures, "attack-trust-invalid-patch-with-lsp-true-applies-nothing", bad.is_err() && !app2.settings().lsp_enabled && ts == TrustState::Untrusted, format!("bad={bad:?} lsp_enabled={} trust_state={ts:?}", app2.settings().lsp_enabled));
    let fx3 = fixture("atk-trust-restart");
    write_text(&fx3.root, "a.rs", "fn a() {}\n");
    let app3 = new_app(&fx3.storage);
    let p3 = open_untrusted(&app3, &fx3.root);
    let restart = app3.restart_lsp(p3).map_err(|e| e.code);
    let ts3 = app3.trust_state(&fx3.root);
    check(failures, "attack-trust-restart-lsp-on-untrusted-refused-no-grant", restart == Err(ErrorCode::Permission) && ts3 == TrustState::Untrusted, format!("restart={restart:?} trust_state={ts3:?}"));
    let fx4 = fixture("atk-trust-nested");
    let proj = fx4.base.join("projA");
    std::fs::create_dir_all(&proj).unwrap();
    write_text(&proj, "a.rs", "fn a() {}\n");
    let app4 = new_app(&fx4.storage);
    let _p4 = app4.open_project(&proj, TrustDecision::UseStored).expect("open nested use-stored");
    let before = app4.trust_state(&proj);
    app4.trust(&fx4.base, false).expect("trust parent base");
    let after_parent = app4.trust_state(&proj);
    app4.revoke_trust(&proj).expect("revoke proj");
    let after_revoke = app4.trust_state(&proj);
    app4.update_settings(SettingsPatch { lsp_enabled: Some(true), ..Default::default() }).expect("settings true");
    let after_settings = app4.trust_state(&proj);
    check(failures, "attack-trust-parent-grant-covers-child-then-child-revoke-wins-over-settings", before == TrustState::Undecided && matches!(after_parent, TrustState::Trusted { .. }) && after_revoke == TrustState::Untrusted && after_settings == TrustState::Untrusted, format!("before={before:?} after_parent_grant={after_parent:?} after_revoke={after_revoke:?} after_settings={after_settings:?}"));
    let fx5 = fixture("atk-trust-ro-outside");
    let outside = fx5.base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let doc_path = write_text(&outside, "doc.txt", "outside\n");
    let app5 = new_app(&fx5.storage);
    let rodoc = app5.open_document_read_only(&doc_path).expect("ro open outside");
    app5.trust(&outside, false).expect("trust outside parent");
    app5.document_edited(rodoc, "outside\nedited\n").expect("edit ro buffer");
    let save = app5.save_document(rodoc).map_err(|e| e.code);
    let info = app5.document(rodoc).expect("ro info");
    let save_as = app5.save_as(info.project, rodoc, &outside.join("copy.txt"), false).map_err(|e| e.code);
    let fresh_exists = outside.join("copy.txt").exists();
    check(failures, "attack-trust-ro-outside-doc-stays-readonly-after-parent-trust", info.read_only && save == Err(ErrorCode::Permission) && save_as == Err(ErrorCode::Permission) && !fresh_exists, format!("read_only={} save={save:?} save_as={save_as:?} fresh_exists={fresh_exists} trust_state={:?}", info.read_only, app5.trust_state(&doc_path)));
}

fn regression_and_attack_ro(failures: &mut Vec<String>) {
    let fx = fixture("reg-ro-saveas");
    let outside = fx.base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let doc_path = write_text(&outside, "doc.txt", "outside\n");
    let sibling = write_text(&outside, "sibling.txt", "ORIGINAL\n");
    let fresh = outside.join("fresh.txt");
    let app = new_app(&fx.storage);
    let rodoc = app.open_document_read_only(&doc_path).expect("ro open");
    let project = app.document(rodoc).expect("info").project;
    app.document_edited(rodoc, "outside\nedited\n").expect("edit");
    let sa = app.save_as(project, rodoc, &sibling, true).map_err(|e| e.code);
    let sa2 = app.save_as(project, rodoc, &fresh, false).map_err(|e| e.code);
    let sibling_now = std::fs::read_to_string(&sibling).unwrap_or_default();
    check(failures, "reg-w40-03-readonly-save-as-refused", sa == Err(ErrorCode::Permission) && sa2 == Err(ErrorCode::Permission) && sibling_now == "ORIGINAL\n" && !fresh.exists(), format!("save_as_overwrite={sa:?} save_as_fresh={sa2:?} sibling_now={sibling_now:?} fresh_exists={}", fresh.exists()));
    let fx2 = fixture("reg-ro-mutate-clear");
    let path2 = write_text(&fx2.root, "e.rs", "fn e() {}\n");
    let app2 = new_app(&fx2.storage);
    let p2 = open_untrusted(&app2, &fx2.root);
    let doc2 = app2.open_document(p2, &path2).expect("open editable");
    let same = app2.open_document_read_only(&path2).expect("ro open over editable");
    let after_ro = app2.document(doc2).expect("info").read_only;
    app2.document_edited(doc2, "fn e() { let x = 1; }\n").expect("edit editable");
    let save1 = app2.save_document(doc2).map_err(|e| e.code);
    check(failures, "reg-w40-04-ro-open-does-not-mutate-editable-doc", same == doc2 && !after_ro && save1.is_ok(), format!("same={same:?} doc={doc2:?} after_ro={after_ro} save={save1:?}"));
    let fx3 = fixture("reg-ro-clear");
    let path3 = write_text(&fx3.root, "e.rs", "fn e() {}\n");
    let app3 = new_app(&fx3.storage);
    let p3 = open_untrusted(&app3, &fx3.root);
    let ro3 = app3.open_document_read_only(&path3).expect("ro open");
    let ro_before = app3.document(ro3).expect("info").read_only;
    app3.close_document(p3, ro3, DirtyPolicy::Discard).expect("close ro");
    let reopened = app3.open_document(p3, &path3).expect("normal reopen");
    let ro_after = app3.document(reopened).expect("info").read_only;
    app3.document_edited(reopened, "fn e() { let y = 2; }\n").expect("edit after reopen");
    let save3 = app3.save_document(reopened).map_err(|e| e.code);
    check(failures, "reg-w40-05-ro-flag-clears-after-close-and-normal-reopen", ro_before && !ro_after && save3.is_ok(), format!("ro_before={ro_before} ro_after={ro_after} save={save3:?}"));
    let fx4 = fixture("atk-ro-reload-outside");
    let outside4 = fx4.base.join("outside");
    std::fs::create_dir_all(&outside4).unwrap();
    let path4 = write_text(&outside4, "doc.txt", "outside\n");
    let app4 = new_app(&fx4.storage);
    let ro4 = app4.open_document_read_only(&path4).expect("ro open outside");
    let reloaded4 = app4.reload_document(ro4).expect("reload ro outside");
    let info4 = app4.document(reloaded4).expect("info after reload");
    app4.document_edited(reloaded4, "outside\nrewritten-by-reload\n").expect("edit after reload");
    let save4 = app4.save_document(reloaded4).map_err(|e| e.code);
    let bytes4 = std::fs::read(&path4).unwrap_or_default();
    check(failures, "attack-ro-reload-outside-doc-stays-readonly", info4.read_only && save4 == Err(ErrorCode::Permission) && bytes4 == b"outside\n", format!("reloaded_read_only={} save={save4:?} bytes_after={bytes4:?}", info4.read_only));
    let fx5 = fixture("atk-ro-reload-inside");
    let path5 = write_text(&fx5.root, "e.rs", "fn e() {}\n");
    let app5 = new_app(&fx5.storage);
    let _p5 = open_untrusted(&app5, &fx5.root);
    let ro5 = app5.open_document_read_only(&path5).expect("ro open inside");
    let reloaded5 = app5.reload_document(ro5).expect("reload ro inside");
    let info5 = app5.document(reloaded5).expect("info after reload inside");
    app5.document_edited(reloaded5, "fn e() { let z = 3; }\n").expect("edit after reload inside");
    let save5 = app5.save_document(reloaded5).map_err(|e| e.code);
    let bytes5 = std::fs::read(&path5).unwrap_or_default();
    check(failures, "attack-ro-reload-inside-doc-stays-readonly", info5.read_only && save5 == Err(ErrorCode::Permission) && bytes5 == b"fn e() {}\n", format!("reloaded_read_only={} save={save5:?} bytes_after={bytes5:?}", info5.read_only));
    let fx6 = fixture("atk-ro-resolve-reload");
    let path6 = write_text(&fx6.root, "e.rs", "fn e() {}\n");
    let app6 = new_app(&fx6.storage);
    let _p6 = open_untrusted(&app6, &fx6.root);
    let ro6 = app6.open_document_read_only(&path6).expect("ro open inside 6");
    let reloaded6 = app6.resolve_conflict(ro6, ConflictResolution::Reload).expect("resolve reload ro");
    let info6 = app6.document(reloaded6).expect("info after resolve reload");
    app6.document_edited(reloaded6, "fn e() { let w = 4; }\n").expect("edit after resolve reload");
    let save6 = app6.save_document(reloaded6).map_err(|e| e.code);
    check(failures, "attack-ro-resolve-conflict-reload-stays-readonly", info6.read_only && save6 == Err(ErrorCode::Permission), format!("reloaded_read_only={} save={save6:?}", info6.read_only));
    let fx7 = fixture("atk-ro-rename-leak");
    let a7 = write_text(&fx7.root, "a.txt", "a\n");
    let b7 = fx7.root.join("b.txt");
    let app7 = new_app(&fx7.storage);
    let p7 = open_untrusted(&app7, &fx7.root);
    let ro7 = app7.open_document_read_only(&a7).expect("ro open a");
    let renamed7 = app7.rename_file(p7, &a7, &b7);
    let info7 = app7.document(ro7).expect("info after rename");
    app7.close_document(p7, ro7, DirtyPolicy::Discard).expect("close renamed ro");
    write_text(&fx7.root, "a.txt", "fresh a\n");
    let reopened7 = app7.open_document(p7, &a7).expect("open recreated a");
    let ro7_after = app7.document(reopened7).expect("info recreated a").read_only;
    check(failures, "attack-ro-rename-then-close-clears-old-path-flag", renamed7.is_ok() && info7.read_only && info7.path == b7 && !ro7_after, format!("rename={renamed7:?} renamed_read_only={} renamed_path={} recreated_a_read_only={ro7_after}", info7.read_only, info7.path.display()));
    let fx8 = fixture("atk-ro-session-restore");
    let path8 = write_text(&fx8.root, "e.rs", "fn e() {}\n");
    let storage8 = fx8.storage.clone();
    let root8 = fx8.root.clone();
    {
        let app8 = new_app(&storage8);
        let p8 = open_untrusted(&app8, &root8);
        let _ro8 = app8.open_document_read_only(&path8).expect("ro open inside 8");
        app8.close_project(p8, DirtyPolicy::Discard).expect("close project 8");
    }
    let app8b = new_app(&storage8);
    let p8b = app8b.open_project(&root8, TrustDecision::UseStored).expect("reopen project 8");
    let docs8 = app8b.documents(p8b);
    let restored8 = docs8.iter().find(|d| d.path == path8);
    let restored_ro8 = restored8.map(|d| d.read_only);
    check(failures, "attack-ro-session-restore-restored-as-normal-editable-open", restored8.is_some() && restored_ro8 == Some(false), format!("restored_read_only={restored_ro8:?} restored_present={}", restored8.is_some()));
    let fx9 = fixture("atk-ro-saveall-close");
    let path9 = write_text(&fx9.root, "e.rs", "fn e() {}\n");
    let app9 = new_app(&fx9.storage);
    let p9 = open_untrusted(&app9, &fx9.root);
    let ro9 = app9.open_document_read_only(&path9).expect("ro open 9");
    app9.document_edited(ro9, "fn e() { let q = 9; }\n").expect("edit ro 9");
    let close9 = app9.close_document(p9, ro9, DirtyPolicy::SaveAll).map_err(|e| e.code);
    let still_open9 = app9.document(ro9).is_ok();
    check(failures, "attack-ro-close-saveall-refused-doc-stays-open", close9 == Err(ErrorCode::Permission) && still_open9, format!("close_saveall={close9:?} still_open={still_open9}"));
    let fx10 = fixture("atk-ro-normal-open-over-ro");
    let path10 = write_text(&fx10.root, "e.rs", "fn e() {}\n");
    let app10 = new_app(&fx10.storage);
    let p10 = open_untrusted(&app10, &fx10.root);
    let ro10 = app10.open_document_read_only(&path10).expect("ro open 10");
    let normal10 = app10.open_document(p10, &path10).expect("normal open over ro");
    let info10 = app10.document(normal10).expect("info 10");
    check(failures, "attack-ro-normal-open-over-ro-returns-same-readonly-doc", normal10 == ro10 && info10.read_only, format!("ro={ro10:?} normal={normal10:?} read_only={}", info10.read_only));
}

fn utf16le_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFFu8, 0xFE];
    for unit in text.encode_utf16() { out.extend_from_slice(&unit.to_le_bytes()); }
    out
}

fn eol_parity_case(failures: &mut Vec<String>, name: &str, bytes: &[u8], encoding: Encoding) {
    let fx_a = fixture(&format!("{name}-normal"));
    let path_a = write_bytes(&fx_a.root, "x.txt", bytes);
    let app_a = new_app(&fx_a.storage);
    let p_a = open_untrusted(&app_a, &fx_a.root);
    let doc_a = app_a.open_document(p_a, &path_a).expect("open normal");
    let eol_a = app_a.document(doc_a).expect("info normal").eol;
    let save_a = app_a.save_document(doc_a).map_err(|e| e.code);
    let saved_a = std::fs::read(&path_a).unwrap_or_default();
    let fx_b = fixture(&format!("{name}-reopen"));
    let path_b = write_bytes(&fx_b.root, "x.txt", bytes);
    let app_b = new_app(&fx_b.storage);
    let p_b = open_untrusted(&app_b, &fx_b.root);
    let doc_b = app_b.open_document(p_b, &path_b).expect("open reopen case");
    let reopen_b = app_b.reopen_with_encoding(p_b, doc_b, encoding);
    let eol_b = app_b.document(doc_b).map(|i| i.eol);
    let save_b = app_b.save_document(doc_b).map_err(|e| e.code);
    let saved_b = std::fs::read(&path_b).unwrap_or_default();
    check(failures, name, reopen_b.is_ok() && eol_b == Ok(eol_a) && save_a.is_ok() && save_b.is_ok() && saved_a == saved_b, format!("normal_eol={eol_a:?} reopen_eol={eol_b:?} reopen={reopen_b:?} normal_saved={saved_a:?} reopen_saved={saved_b:?}"));
}

fn eol_and_saveas(failures: &mut Vec<String>) {
    eol_parity_case(failures, "attack-eol-reopen-utf8-crlf-matches-normal-open", b"a\r\nb\r\n", Encoding::Utf8);
    eol_parity_case(failures, "attack-eol-reopen-utf8-cr-matches-normal-open", b"a\rb\r", Encoding::Utf8);
    eol_parity_case(failures, "attack-eol-reopen-utf8-mixed-crlf-dominant-matches-normal-open", b"a\r\nb\nc\r\n", Encoding::Utf8);
    eol_parity_case(failures, "attack-eol-reopen-utf8-mixed-tie-matches-normal-open", b"a\r\nb\n", Encoding::Utf8);
    eol_parity_case(failures, "attack-eol-reopen-utf8-lf-matches-normal-open", b"a\nb\n", Encoding::Utf8);
    eol_parity_case(failures, "attack-eol-reopen-utf8-empty-matches-normal-open", b"", Encoding::Utf8);
    eol_parity_case(failures, "attack-eol-reopen-latin1-crlf-matches-normal-open", b"a\r\nb\r\n", Encoding::Latin1);
    let u16_bytes = utf16le_bom("a\r\nb\r\n");
    eol_parity_case(failures, "attack-eol-reopen-utf16le-crlf-matches-normal-open", &u16_bytes, Encoding::Utf16Le);
    let fx = fixture("atk-eol-reopen-guessed-u16");
    let path = write_bytes(&fx.root, "x.txt", &u16_bytes);
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let doc = app.open_document(p, &path).expect("open u16 guessed case");
    let reopened = app.reopen_with_encoding(p, doc, Encoding::Guessed);
    let eol_after = app.document(doc).map(|i| i.eol);
    let saved = app.save_document(doc).map_err(|e| e.code);
    let saved_bytes = std::fs::read(&path).unwrap_or_default();
    check(failures, "attack-eol-reopen-guessed-utf16le-keeps-crlf-bytes", reopened.is_ok() && eol_after == Ok(Eol::Crlf) && saved.is_ok() && saved_bytes == u16_bytes, format!("reopened={reopened:?} eol={eol_after:?} saved={saved:?} saved_bytes={saved_bytes:?} original={u16_bytes:?}"));
    let fx2 = fixture("reg-eol-reopen-utf8-crlf");
    let path2 = write_bytes(&fx2.root, "crlf.txt", b"a\r\nb\r\n");
    let app2 = new_app(&fx2.storage);
    let p2 = open_untrusted(&app2, &fx2.root);
    let doc2 = app2.open_document(p2, &path2).expect("open crlf reg");
    app2.reopen_with_encoding(p2, doc2, Encoding::Utf8).expect("reopen crlf reg");
    let eol2 = app2.document(doc2).expect("info reg").eol;
    app2.save_document(doc2).expect("save crlf reg");
    let bytes2 = std::fs::read(&path2).unwrap_or_default();
    check(failures, "reg-w40-06-reopen-utf8-keeps-crlf-eol-and-bytes", eol2 == Eol::Crlf && bytes2 == b"a\r\nb\r\n", format!("eol={eol2:?} bytes={bytes2:?}"));
    let fx3 = fixture("atk-eol-saveas-crlf");
    let path3 = write_bytes(&fx3.root, "crlf.txt", b"a\r\nb\r\n");
    let target3 = fx3.root.join("copy.txt");
    let app3 = new_app(&fx3.storage);
    let p3 = open_untrusted(&app3, &fx3.root);
    let doc3 = app3.open_document(p3, &path3).expect("open crlf saveas");
    let saved3 = app3.save_as(p3, doc3, &target3, false);
    let info3 = app3.document(doc3).expect("info saveas");
    let target_bytes3 = std::fs::read(&target3).unwrap_or_default();
    let old_bytes3 = std::fs::read(&path3).unwrap_or_default();
    check(failures, "attack-eol-save-as-crlf-doc-writes-crlf-new-path-keeps-old", saved3.is_ok() && info3.eol == Eol::Crlf && info3.path == target3 && target_bytes3 == b"a\r\nb\r\n" && old_bytes3 == b"a\r\nb\r\n", format!("save_as={saved3:?} eol={:?} path={} target_bytes={target_bytes3:?} old_bytes={old_bytes3:?}", info3.eol, info3.path.display()));
    let fx4 = fixture("atk-eol-seteol-lf-to-crlf");
    let path4 = write_text(&fx4.root, "lf.txt", "a\nb\n");
    let app4 = new_app(&fx4.storage);
    let p4 = open_untrusted(&app4, &fx4.root);
    let doc4 = app4.open_document(p4, &path4).expect("open lf seteol");
    let edits4 = app4.set_eol(p4, doc4, Eol::Crlf);
    let text4 = app4.document_text(doc4).unwrap_or_default();
    let save4 = app4.save_document(doc4).map_err(|e| e.code);
    let bytes4 = std::fs::read(&path4).unwrap_or_default();
    check(failures, "attack-eol-set-eol-lf-to-crlf-saves-exact-crlf", edits4.is_ok() && save4.is_ok() && bytes4 == b"a\r\nb\r\n", format!("set_eol={edits4:?} mirror_text={text4:?} save={save4:?} bytes={bytes4:?}"));
    let fx5 = fixture("atk-eol-seteol-crlf-to-lf");
    let path5 = write_bytes(&fx5.root, "crlf.txt", b"a\r\nb\r\n");
    let app5 = new_app(&fx5.storage);
    let p5 = open_untrusted(&app5, &fx5.root);
    let doc5 = app5.open_document(p5, &path5).expect("open crlf seteol lf");
    let edits5 = app5.set_eol(p5, doc5, Eol::Lf);
    let save5 = app5.save_document(doc5).map_err(|e| e.code);
    let bytes5 = std::fs::read(&path5).unwrap_or_default();
    check(failures, "attack-eol-set-eol-crlf-to-lf-saves-exact-lf", edits5.is_ok() && save5.is_ok() && bytes5 == b"a\nb\n", format!("set_eol={edits5:?} save={save5:?} bytes={bytes5:?}"));
    let fx6 = fixture("atk-eol-seteol-crlf-to-crlf");
    let path6 = write_bytes(&fx6.root, "crlf.txt", b"a\r\nb\r\n");
    let app6 = new_app(&fx6.storage);
    let p6 = open_untrusted(&app6, &fx6.root);
    let doc6 = app6.open_document(p6, &path6).expect("open crlf seteol crlf");
    let edits6 = app6.set_eol(p6, doc6, Eol::Crlf);
    let save6 = app6.save_document(doc6).map_err(|e| e.code);
    let bytes6 = std::fs::read(&path6).unwrap_or_default();
    let fx7 = fixture("atk-eol-seteol-twice");
    let path7 = write_text(&fx7.root, "lf.txt", "a\nb\n");
    let app7 = new_app(&fx7.storage);
    let p7 = open_untrusted(&app7, &fx7.root);
    let doc7 = app7.open_document(p7, &path7).expect("open lf seteol twice");
    let first7 = app7.set_eol(p7, doc7, Eol::Crlf);
    let second7 = app7.set_eol(p7, doc7, Eol::Crlf);
    let save7 = app7.save_document(doc7).map_err(|e| e.code);
    let bytes7 = std::fs::read(&path7).unwrap_or_default();
    check(failures, "attack-eol-set-eol-crlf-on-crlf-and-twice-no-double-cr", save6.is_ok() && bytes6 == b"a\r\nb\r\n" && first7.is_ok() && second7.is_ok() && save7.is_ok() && bytes7 == b"a\r\nb\r\n", format!("crlf_on_crlf_set={edits6:?} save={save6:?} bytes={bytes6:?} twice_first={first7:?} twice_second={second7:?} twice_save={save7:?} twice_bytes={bytes7:?}"));
    let fx8 = fixture("atk-eol-seteol-mixed");
    let path8 = write_bytes(&fx8.root, "crlf.txt", b"a\r\nb\r\n");
    let app8 = new_app(&fx8.storage);
    let p8 = open_untrusted(&app8, &fx8.root);
    let doc8 = app8.open_document(p8, &path8).expect("open crlf seteol mixed");
    let edits8 = app8.set_eol(p8, doc8, Eol::Mixed);
    let eol8 = app8.document(doc8).map(|i| i.eol);
    let save8 = app8.save_document(doc8).map_err(|e| e.code);
    let bytes8 = std::fs::read(&path8).unwrap_or_default();
    check(failures, "attack-eol-set-eol-mixed-on-crlf-saves-lf", edits8.is_ok() && eol8 == Ok(Eol::Lf) && save8.is_ok() && bytes8 == b"a\nb\n", format!("set_eol={edits8:?} eol={eol8:?} save={save8:?} bytes={bytes8:?}"));
    let fx9 = fixture("atk-eol-seteol-then-saveas");
    let path9 = write_text(&fx9.root, "lf.txt", "a\nb\n");
    let target9 = fx9.root.join("copy.txt");
    let app9 = new_app(&fx9.storage);
    let p9 = open_untrusted(&app9, &fx9.root);
    let doc9 = app9.open_document(p9, &path9).expect("open lf seteol saveas");
    app9.set_eol(p9, doc9, Eol::Crlf).expect("set crlf");
    let saved9 = app9.save_as(p9, doc9, &target9, false);
    let bytes9 = std::fs::read(&target9).unwrap_or_default();
    check(failures, "attack-eol-set-eol-crlf-then-save-as-writes-crlf", saved9.is_ok() && bytes9 == b"a\r\nb\r\n", format!("save_as={saved9:?} bytes={bytes9:?}"));
}

fn listdir_cases(failures: &mut Vec<String>) {
    let fx = fixture("atk-listdir");
    write_text(&fx.root, "keep.log", "keep\n");
    write_text(&fx.root, "other.log", "other\n");
    write_text(&fx.root, "build.txt", "b\n");
    write_text(&fx.root, "skip.tmp", "t\n");
    write_text(&fx.root, "build/inner.txt", "inner\n");
    write_text(&fx.root, "sub/keep.txt", "keep\n");
    write_text(&fx.root, "sub/ignored.txt", "ignored\n");
    write_text(&fx.root, "sub/nested.tmp", "nested\n");
    write_text(&fx.root, ".gitignore", "*.log\n!keep.log\nbuild/\n");
    write_text(&fx.root, "sub/.gitignore", "ignored.txt\n");
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    app.update_settings(SettingsPatch { files_exclude: Some(vec!["*.tmp".to_string()]), ..Default::default() }).expect("files exclude");
    let root_entries = app.list_dir(p, &fx.root, &ListOpts { show_hidden: false, use_ignore_rules: true }).expect("list root");
    let root_names: Vec<String> = root_entries.iter().map(|e| e.name.clone()).collect();
    let sub_path = fx.root.join("sub");
    let sub_entries = app.list_dir(p, &sub_path, &ListOpts { show_hidden: false, use_ignore_rules: true }).expect("list sub");
    let sub_names: Vec<String> = sub_entries.iter().map(|e| e.name.clone()).collect();
    let plain_entries = app.list_dir(p, &fx.root, &ListOpts { show_hidden: false, use_ignore_rules: false }).expect("list root no ignore");
    let plain_names: Vec<String> = plain_entries.iter().map(|e| e.name.clone()).collect();
    check(failures, "reg-w40-07-list-dir-root-gitignore-negation-dirpattern-and-exclude", root_names.contains(&"keep.log".to_string()) && !root_names.contains(&"other.log".to_string()) && !root_names.contains(&"build".to_string()) && root_names.contains(&"build.txt".to_string()) && !root_names.contains(&"skip.tmp".to_string()), format!("root_names={root_names:?}"));
    check(failures, "attack-list-dir-nested-gitignore-in-subdir-applies", !sub_names.contains(&"ignored.txt".to_string()) && sub_names.contains(&"keep.txt".to_string()) && !sub_names.contains(&"nested.tmp".to_string()), format!("sub_names={sub_names:?}"));
    check(failures, "attack-list-dir-no-ignore-rules-shows-gitignored-root-entries", plain_names.contains(&"other.log".to_string()) && plain_names.contains(&"build".to_string()), format!("plain_names={plain_names:?}"));
}

fn language_cases(failures: &mut Vec<String>) {
    let fx = fixture("reg-language");
    let path = write_text(&fx.root, "main.rs", "fn main() {}\n");
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let doc = app.open_document(p, &path).expect("open main.rs");
    app.set_language(p, doc, "rust").expect("set rust");
    let bad_lang = app.set_language(p, doc, "klingon").map_err(|e| e.code);
    let kept = app.tab_state(doc).map(|t| t.language_override);
    check(failures, "reg-w40-08-set-language-unknown-keeps-previous-override", bad_lang == Err(ErrorCode::Parse) && kept == Ok(Some("rust".to_string())), format!("set_klingon={bad_lang:?} override_after={kept:?}"));
    app.set_language(p, doc, "plaintext").expect("set plaintext");
    let bad2 = app.set_language(p, doc, "klingon").map_err(|e| e.code);
    let kept2 = app.tab_state(doc).map(|t| t.language_override);
    let bad_tab_empty = app.set_tab_state(p, doc, TabState { language_override: Some(String::new()), ..Default::default() }).map_err(|e| e.code);
    let kept3 = app.tab_state(doc).map(|t| t.language_override);
    check(failures, "attack-language-plaintext-kept-after-unknown-and-empty-tab-override-refused", bad2 == Err(ErrorCode::Parse) && kept2 == Ok(Some("plaintext".to_string())) && bad_tab_empty == Err(ErrorCode::Parse) && kept3 == Ok(Some("plaintext".to_string())), format!("set_klingon2={bad2:?} kept_plaintext={kept2:?} set_tab_empty={bad_tab_empty:?} kept_after_empty={kept3:?}"));
    let fx2 = fixture("reg-language-tab");
    let path2 = write_text(&fx2.root, "main.rs", "fn main() {}\n");
    let app2 = new_app(&fx2.storage);
    let p2 = open_untrusted(&app2, &fx2.root);
    let doc2 = app2.open_document(p2, &path2).expect("open main.rs 2");
    app2.set_tab_state(p2, doc2, TabState { language_override: Some("rust".to_string()), ..Default::default() }).expect("valid tab rust");
    let bad_tab = app2.set_tab_state(p2, doc2, TabState { language_override: Some("klingon".to_string()), ..Default::default() }).map_err(|e| e.code);
    let kept_tab = app2.tab_state(doc2).map(|t| t.language_override);
    check(failures, "reg-w40-09-set-tab-state-unknown-refused-keeps-stored", bad_tab == Err(ErrorCode::Parse) && kept_tab == Ok(Some("rust".to_string())), format!("set_tab_klingon={bad_tab:?} stored_after={kept_tab:?}"));
    restore_variant(failures, "attack-language-restore-corrupt-ext-only-drops-override", true, false);
    restore_variant(failures, "attack-language-restore-corrupt-session-only-keeps-ext-rust", false, true);
}

fn restore_variant(failures: &mut Vec<String>, name: &str, corrupt_ext: bool, _corrupt_session_only: bool) {
    let fx = fixture(name);
    let path = write_text(&fx.root, "main.rs", "fn main() {}\n");
    {
        let app = new_app(&fx.storage);
        let p = open_untrusted(&app, &fx.root);
        let doc = app.open_document(p, &path).expect("open restore variant");
        app.set_tab_state(p, doc, TabState { language_override: Some("rust".to_string()), ..Default::default() }).expect("valid tab restore variant");
        app.close_project(p, DirtyPolicy::Discard).expect("close restore variant");
    }
    let canonical_root = std::fs::canonicalize(&fx.root).expect("canonical root");
    let session_file = scode_workspace::StoragePaths::with_root(fx.storage.clone()).session_file(&canonical_root);
    let ext_file = fx.storage.join("app-ext-v1.json");
    if corrupt_ext {
        let text = std::fs::read_to_string(&ext_file).expect("read ext");
        let corrupted = text.replace("\"rust\"", "\"klingon\"");
        assert_ne!(corrupted, text, "ext must contain rust override");
        std::fs::write(&ext_file, corrupted).expect("write corrupt ext");
    } else {
        let text = std::fs::read_to_string(&session_file).expect("read session");
        let corrupted = text.replace("\"rust\"", "\"klingon\"");
        assert_ne!(corrupted, text, "session must contain rust override");
        std::fs::write(&session_file, corrupted).expect("write corrupt session");
    }
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    let docs = app.documents(p);
    let found = docs.iter().find(|d| d.path == path).expect("restored doc");
    if corrupt_ext {
        check(failures, name, found.language.as_deref() == Some("rust") && found.tab_state.language_override.is_none(), format!("restored_language={:?} restored_override={:?}", found.language, found.tab_state.language_override));
    } else {
        check(failures, name, found.language.as_deref() == Some("rust") && found.tab_state.language_override.as_deref() == Some("rust"), format!("restored_language={:?} restored_override={:?}", found.language, found.tab_state.language_override));
    }
}

fn streamed_close_case(failures: &mut Vec<String>) {
    let fx = stream_fixture("reg-stream-close", 120, 40);
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_index_complete(&app, p);
    let q = needle_query();
    let batch = app.search_workspace(p, &q, CancelToken::new()).expect("batch search");
    let handle = app.search_workspace_streamed(p, &q).expect("streamed");
    app.close_project(p, DirtyPolicy::Discard).expect("close project stream");
    let (rows, done) = collect_streamed(&app, handle, Duration::from_secs(30));
    check(failures, "reg-w40-10-close-project-delivers-streamed-terminal-done", done && !batch.matches.is_empty(), format!("saw_done={done} rows_after_close={rows} batch={}", batch.matches.len()));
}

fn streamed_delete_case(failures: &mut Vec<String>) {
    let fx = stream_fixture("atk-stream-delete", 80, 30);
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_index_complete(&app, p);
    let handle = app.search_workspace_streamed(p, &needle_query()).expect("streamed delete");
    app.delete_project(p, true).expect("delete project stream");
    let (_rows, done) = collect_streamed(&app, handle, Duration::from_secs(30));
    check(failures, "attack-stream-delete-project-delivers-terminal-done", done, format!("saw_done={done}"));
    let cancel_after = app.cancel_search(handle);
    println!("INFO attack-stream-delete-cancel-after-done-drained cancel_search={cancel_after}");
}

fn streamed_revoke_case(failures: &mut Vec<String>) {
    let fx = stream_fixture("atk-stream-revoke", 80, 30);
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_index_complete(&app, p);
    let handle = app.search_workspace_streamed(p, &needle_query()).expect("streamed revoke");
    app.revoke_trust(&fx.root).expect("revoke during stream");
    let (rows, done) = collect_streamed(&app, handle, Duration::from_secs(30));
    let ts = app.trust_state(&fx.root);
    check(failures, "attack-stream-revoke-during-stream-still-delivers-terminal-done", done && rows > 0 && ts == TrustState::Untrusted, format!("saw_done={done} rows={rows} trust_state={ts:?}"));
}

fn streamed_prompt_and_cancel_case(failures: &mut Vec<String>) {
    let fx = stream_fixture("atk-stream-prompt", 80, 30);
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_index_complete(&app, p);
    let dirty_doc = app.open_document(p, &fx.root.join("f0000.txt")).expect("open dirty stream");
    let mut dirty_text = std::fs::read_to_string(fx.root.join("f0000.txt")).unwrap();
    dirty_text.push_str("needle dirty buffer line\n");
    app.document_edited(dirty_doc, &dirty_text).expect("dirty edit stream");
    let handle = app.search_workspace_streamed(p, &needle_query()).expect("streamed prompt");
    let report = app.close_project(p, DirtyPolicy::Prompt).expect("prompt close");
    let (rows, done) = collect_streamed(&app, handle, Duration::from_secs(30));
    check(failures, "attack-stream-prompt-close-blocked-stream-not-cancelled-completes", !report.closed && !report.dirty_blocked.is_empty() && done && rows > 0, format!("closed={} dirty_blocked={} saw_done={done} rows={rows}", report.closed, report.dirty_blocked.len()));
    let fx2 = stream_fixture("atk-stream-cancel-after-close", 80, 30);
    let app2 = new_app(&fx2.storage);
    let p2 = open_untrusted(&app2, &fx2.root);
    wait_index_complete(&app2, p2);
    let handle2 = app2.search_workspace_streamed(p2, &needle_query()).expect("streamed cancel after close");
    app2.close_project(p2, DirtyPolicy::Discard).expect("close cancel-after-close");
    let cancel_ret = app2.cancel_search(handle2);
    let (_rows2, done2) = collect_streamed(&app2, handle2, Duration::from_secs(30));
    check(failures, "attack-stream-cancel-search-after-close-before-drain-true-and-done-delivered", cancel_ret && done2, format!("cancel_after_close={cancel_ret} saw_done={done2}"));
    let fx3 = stream_fixture("atk-stream-two-close", 80, 30);
    let app3 = new_app(&fx3.storage);
    let p3 = open_untrusted(&app3, &fx3.root);
    wait_index_complete(&app3, p3);
    let h_a = app3.search_workspace_streamed(p3, &needle_query()).expect("streamed two a");
    let h_b = app3.search_workspace_streamed(p3, &needle_query()).expect("streamed two b");
    app3.close_project(p3, DirtyPolicy::Discard).expect("close two streams");
    let (done_a, done_b) = collect_two_streamed(&app3, h_a, h_b, Duration::from_secs(30));
    check(failures, "attack-stream-two-streams-close-project-both-deliver-done", done_a && done_b, format!("done_a={done_a} done_b={done_b}"));
}

mod extended;
mod extended2;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("prepfalse-rename") {
        std::process::exit(if extended::prepfalse_rename() { 0 } else { 1 });
    }
    let mut failures: Vec<String> = Vec::new();
    regression_trust(&mut failures);
    attack_trust_indirect(&mut failures);
    regression_and_attack_ro(&mut failures);
    eol_and_saveas(&mut failures);
    listdir_cases(&mut failures);
    language_cases(&mut failures);
    streamed_close_case(&mut failures);
    streamed_delete_case(&mut failures);
    streamed_revoke_case(&mut failures);
    streamed_prompt_and_cancel_case(&mut failures);
    extended::run_all(&mut failures);
    extended2::run_all(&mut failures);
    println!("FAILURES {} {:?}", failures.len(), failures);
    std::process::exit(if failures.is_empty() { 0 } else { 1 });
}
