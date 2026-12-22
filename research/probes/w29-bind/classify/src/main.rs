
use scode_app::{
    App, AppConfig, DirtyPolicy, DocHandle, EditOrigin, FindQuery, ProjectHandle, ReplaceScope,
    TrustDecision,
};
use scode_proto::{
    ByteEdit, ByteRange, DocDelta, DocId, DocumentConfig, EditorConfig, ErrorCode, LineCol,
    LineColRange, RequestId, Revision, ScodeError, TextEdit, Utf16Range, WorkspaceConfig,
    WorkspaceConfigPatch,
};
use scode_search::{CancelToken, TextQuery};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn quantiles(mut xs: Vec<f64>) -> (f64, f64, f64) {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let at = |p: f64| xs[((xs.len() as f64 * p) as usize).min(xs.len() - 1)];
    (xs[0], at(0.5), at(0.95))
}

fn time_it<F: FnMut()>(name: &str, warmup: usize, iters: usize, mut f: F) {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let (min, p50, p95) = quantiles(samples);
    println!("CLASSIFY {} min_ms={:.4} p50_ms={:.4} p95_ms={:.4}", name, min, p50, p95);
}

fn time_once<F: FnOnce()>(name: &str, f: F) {
    let t0 = Instant::now();
    f();
    println!("CLASSIFY {} once_ms={:.4}", name, t0.elapsed().as_secs_f64() * 1000.0);
}

fn roundtrip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
    name: &str,
    v: &T,
) {
    match serde_json::to_string(v) {
        Ok(s) => match serde_json::from_str::<T>(&s) {
            Ok(back) => println!(
                "JSONRT {} {}",
                name,
                if &back == v { "PASS" } else { "FAIL_VALUE" }
            ),
            Err(e) => println!("JSONRT {} FAIL_DE {} {}", name, name, e),
        },
        Err(e) => println!("JSONRT {} FAIL_SER {} {}", name, name, e),
    }
}

fn main() {
    let base: PathBuf = std::env::var_os("W29_CLASSIFY_BASE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join("cache/w29-bind/classify-fixture")
        });
    let root = base.join("proj");
    let storage = base.join("storage");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("perf")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "fn helper() {}\nfn lib_only() {}\n").unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() { helper(); }\nfn other() {}\n").unwrap();
    std::fs::write(root.join("data.json"), "{\"a\": 1}\n").unwrap();
    let mut big = String::new();
    for i in 0..10_000 {
        big.push_str(&format!("fn f{}() {{ helper(); }}\n", i));
    }
    std::fs::write(root.join("perf/big.rs"), &big).unwrap();

    println!("JSONRT_BEGIN");
    roundtrip("ByteRange", &ByteRange { start: 3, end: 9 });
    roundtrip("Utf16Range", &Utf16Range { start: 3, end: 9 });
    roundtrip("LineCol", &LineCol::new(2, 5));
    roundtrip(
        "LineColRange",
        &LineColRange { start: LineCol::new(0, 1), end: LineCol::new(2, 3) },
    );
    roundtrip(
        "TextEdit",
        &TextEdit { start_utf16: 1, end_utf16: 4, new_text: "x".into() },
    );
    roundtrip(
        "ByteEdit",
        &ByteEdit { start_byte: 1, end_byte: 4, new_text: "y".into() },
    );
    roundtrip(
        "DocDelta",
        &DocDelta {
            doc: DocId(1),
            from: Revision::ZERO,
            to: Revision(1),
            origin: Default::default(),
            edits: Default::default(),
            full_len_utf16: 9,
        },
    );
    roundtrip("DocId", &DocId(7));
    roundtrip("RevisionMax", &Revision(u64::MAX));
    roundtrip("RequestId", &RequestId(9));
    roundtrip("ErrorCode", &ErrorCode::Parse);
    roundtrip(
        "ScodeError",
        &ScodeError::new(ErrorCode::Io, "disk").with_retryable(true),
    );
    roundtrip("DocumentConfig", &DocumentConfig::default());
    roundtrip("EditorConfig", &EditorConfig::default());
    roundtrip("WorkspaceConfig", &WorkspaceConfig::default());
    roundtrip("WorkspaceConfigPatch", &WorkspaceConfigPatch::default());
    println!(
        "JSONRT two53plus1_as_f64_lossy={}",
        (9007199254740993u64 as f64) as u64 != 9007199254740993u64
    );
    println!("JSONRT_END");

    let mut cfg = AppConfig::with_storage_root(storage.clone());
    cfg.request_timeout = Duration::from_secs(2);
    let app = App::new(cfg).expect("app new timed below in separate run");

    let (project, open_ms) = {
        let t0 = Instant::now();
        let p = app.open_project(&root, TrustDecision::Untrusted).expect("open");
        (p, t0.elapsed().as_secs_f64() * 1000.0)
    };
    println!("CLASSIFY open_project_untrusted_small once_ms={:.4}", open_ms);
    let _ = black_box(project);

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let evs = app.poll_events(Duration::from_millis(50));
        if evs.iter().any(|e| matches!(e, scode_app::AppEvent::IndexReady { complete: true, .. })) {
            break;
        }
        assert!(Instant::now() < deadline, "index not ready");
    }

    let main_path = root.join("src/main.rs");
    let big_path: PathBuf = root.join("perf/big.rs");
    let doc = app.open_document(project, &main_path).expect("open main");
    let big_doc = app.open_document(project, &big_path).expect("open big");
    let big_info = app.document(big_doc).expect("big info");
    let big_text = app.document_text(big_doc).expect("big text");

    time_it("poll_events0", 3, 31, || {
        black_box(app.poll_events(Duration::ZERO).len());
    });
    time_it("quick_open_small", 3, 31, || {
        black_box(app.quick_open(project, "lib", 10).map(|v| v.len()));
    });
    time_it("documents", 3, 31, || {
        black_box(app.documents(project).len());
    });
    time_it("document", 3, 31, || {
        black_box(app.document(doc).map(|d| d.len_bytes));
    });
    time_it("document_big", 3, 31, || {
        black_box(app.document(big_doc).map(|d| d.len_bytes));
    });
    time_it("document_text_big_248890B", 3, 11, || {
        black_box(app.document_text(big_doc).map(|s| s.len()));
    });
    time_it("capabilities", 3, 31, || {
        black_box(app.capabilities(Path::new(&root)).lsp);
    });
    time_it("palette_3cmds", 3, 31, || {
        black_box(app.palette(&["open", "save", "search"], "op", 10).len());
    });
    time_it("undo_boundary", 3, 31, || {
        black_box(app.undo_boundary(doc));
    });
    time_it("cancel_bogus", 3, 31, || {
        black_box(app.cancel(RequestId::new(999_999)));
    });
    time_it("diagnostics_untrusted", 3, 31, || {
        black_box(app.diagnostics(doc).len());
    });
    time_it("has_diagnostics_untrusted", 3, 31, || {
        black_box(app.has_diagnostics(doc));
    });
    time_it("lsp_status_untrusted", 3, 31, || {
        black_box(app.lsp_status(project).len());
    });
    time_it("highlight_small_full_38B", 3, 31, || {
        let b = app
            .highlight(doc, ByteRange { start: 0, end: 38 }, Duration::from_millis(100))
            .unwrap();
        black_box(b.tokens.len());
    });
    time_it("highlight_big_full_248890B", 1, 5, || {
        let b = app
            .highlight(
                big_doc,
                ByteRange { start: 0, end: big_info.len_bytes as u32 },
                Duration::from_secs(5),
            )
            .unwrap();
        black_box(b.tokens.len());
    });
    time_it("highlight_big_first_line", 3, 31, || {
        let b = app
            .highlight(big_doc, ByteRange { start: 0, end: 24 }, Duration::from_millis(100))
            .unwrap();
        black_box(b.tokens.len());
    });
    time_it("folds_big", 1, 11, || {
        black_box(app.folds(big_doc).map(|v| v.len()));
    });
    time_it("bracket_at_big", 3, 31, || {
        black_box(app.bracket_at(big_doc, 12).map(|o| o.is_some()));
    });
    time_it("find_big_helper", 1, 11, || {
        let q = FindQuery::literal("helper");
        black_box(app.find_in_document(big_doc, &q).map(|v| v.len()));
    });
    time_it("find_small", 3, 31, || {
        let q = FindQuery::literal("helper");
        black_box(app.find_in_document(doc, &q).map(|v| v.len()));
    });
    time_it("replace_one_big", 1, 11, || {
        let q = FindQuery::literal("helper");
        let range = scode_proto::Utf16Range { start: 10, end: 16 };
        black_box(
            app.replace_in_document(big_doc, &q, "helper", ReplaceScope::One { range })
                .map(|v| v.len()),
        );
    });

    let mut calls = 0usize;
    time_it("apply_edits_big_empty_batch", 1, 21, || {
        calls += 1;
        let at = big_info.len_utf16 as u32 + calls as u32;
        let e = TextEdit::insert(at, "x");
        black_box(app.apply_edits(big_doc, &[], EditOrigin::Programmatic).map(|v| v.len()));
        let _ = e;
    });
    time_it("apply_edits_big_real_insert", 1, 11, || {
        let cur = app.document_text(big_doc).unwrap().encode_utf16().count() as u32;
        let e = TextEdit::insert(cur, "x");
        black_box(app.apply_edits(big_doc, &[e], EditOrigin::Programmatic).map(|v| v.len()));
    });

    let typed = format!("{}// typed\n", big_text);
    time_it("document_edited_big_wholevalue", 0, 5, || {
        black_box(app.document_edited(big_doc, &typed).map(|o| o.is_some()));
    });

    time_it("search_workspace_small", 1, 5, || {
        let q = TextQuery { pattern: "helper".into(), ..Default::default() };
        black_box(app.search_workspace(project, &q, CancelToken::new()).map(|o| o.matches.len()));
    });
    time_it("structural_search_small", 1, 3, || {
        let q = scode_search::StructuralQuery {
            pattern: "fn $F() {}".into(),
            ..Default::default()
        };
        black_box(app.structural_search(project, &q, CancelToken::new()).map(|o| o.matches.len()));
    });

    time_it("completion_untrusted_errpath", 3, 11, || {
        black_box(app.completion(doc, LineCol::new(0, 0)).map(|p| p.id().as_u64()));
    });
    time_it("hover_untrusted_errpath", 3, 11, || {
        black_box(app.hover(doc, LineCol::new(0, 0)).map(|p| p.id().as_u64()));
    });
    time_it("definition_untrusted_errpath", 3, 11, || {
        black_box(app.definition(doc, LineCol::new(0, 0)).map(|p| p.id().as_u64()));
    });
    time_it("references_untrusted_errpath", 3, 11, || {
        black_box(app.references(doc, LineCol::new(0, 0)).map(|p| p.id().as_u64()));
    });
    time_it("rename_symbol_untrusted_errpath", 3, 11, || {
        black_box(app.rename_symbol(doc, LineCol::new(0, 0), "x").map(|p| p.id().as_u64()));
    });
    time_it("format_untrusted_errpath", 3, 11, || {
        black_box(app.format_document(doc).map(|p| p.id().as_u64()));
    });
    time_it("code_actions_untrusted_errpath", 3, 11, || {
        let r = LineColRange { start: LineCol::new(0, 0), end: LineCol::new(0, 1) };
        black_box(app.code_actions(doc, r).map(|p| p.id().as_u64()));
    });
    time_it("apply_code_action_untrusted", 3, 11, || {
        black_box(app.apply_code_action(doc, 0).map(|a| match a {
            scode_app::ApplyCodeAction::Edits(v) => v.len(),
            _ => 0,
        }));
    });

    time_once("open_document_json", || {
        black_box(app.open_document(project, &root.join("data.json")).map(|h| h.as_u64()));
    });
    time_once("app_new_second", || {
        let a2 = App::new(AppConfig::with_storage_root(base.join("storage2"))).expect("app2");
        black_box(a2.documents(ProjectHandle::new(1)).len());
    });
    time_once("new_file_small", || {
        black_box(
            app.new_file(project, Path::new("src/new1.rs"), "fn n() {}\n")
                .map(|h| h.as_u64()),
        );
    });
    time_once("create_folder", || {
        black_box(app.create_folder(project, Path::new("src/sub")));
    });
    time_once("rename_file_small", || {
        black_box(
            app.rename_file(project, Path::new("src/new1.rs"), Path::new("src/new2.rs"))
                .map(|r| r.edits_applied),
        );
    });
    time_once("delete_file_small", || {
        black_box(app.delete_file(project, Path::new("src/new2.rs"), DirtyPolicy::Discard));
    });
    time_once("trust", || {
        black_box(app.trust(Path::new(&root), false));
    });
    time_once("revoke_trust", || {
        black_box(app.revoke_trust(Path::new(&root)));
    });
    time_once("save_document_big", || {
        black_box(app.save_document(big_doc).map(|r| r.bytes_written));
    });
    time_once("save_all", || {
        black_box(app.save_all(project).map(|r| r.saved.len()));
    });
    time_once("reload_document_big", || {
        let h: DocHandle = black_box(app.reload_document(big_doc).expect("reload"));
        black_box(h.as_u64());
    });
    time_once("close_document_big", || {
        black_box(app.close_document(project, big_doc, DirtyPolicy::Discard));
    });
    time_once("delete_project_errpath_confirm_false", || {
        black_box(app.delete_project(ProjectHandle::new(999_999), false));
    });
    time_once("close_project", || {
        black_box(app.close_project(project, DirtyPolicy::Discard).map(|r| r.closed));
    });

    {
        use serde_json::{json, Value};
        let app2 = App::new(AppConfig::with_storage_root(base.join("storage-serde"))).expect("app2 serde");
        fn dispatch(app: &App, req: &Value) -> Value {
            let op = req["op"].as_str().unwrap_or("");
            let num = |k: &str| req[k].as_u64().unwrap_or(0);
            match op {
                "open_project" => {
                    let r = app.open_project(Path::new(req["root"].as_str().unwrap_or("")), TrustDecision::Untrusted);
                    json!({"op": op, "result": r.map(|h| h.as_u64()).map_err(|e| e.code.as_str().to_string())})
                }
                "open_document" => {
                    let r = app.open_document(ProjectHandle::new(num("project")), Path::new(req["path"].as_str().unwrap_or("")));
                    json!({"op": op, "result": r.map(|h| h.as_u64()).map_err(|e| e.code.as_str().to_string())})
                }
                "documents" => {
                    let ds = app.documents(ProjectHandle::new(num("project")));
                    json!({"op": op, "result": ds.iter().map(|d| json!({"handle": d.handle.as_u64(), "path": d.path.to_string_lossy(), "lenBytes": d.len_bytes})).collect::<Vec<_>>()})
                }
                "apply_edits" => {
                    let edits: Vec<TextEdit> = req["edits"].as_array().map(|a| a.iter().map(|e| TextEdit { start_utf16: e["startUtf16"].as_u64().unwrap() as u32, end_utf16: e["endUtf16"].as_u64().unwrap() as u32, new_text: e["newText"].as_str().unwrap_or("").into() }).collect()).unwrap_or_default();
                    let r = app.apply_edits(DocHandle::new(num("doc")), &edits, EditOrigin::Programmatic);
                    json!({"op": op, "result": r.map(|v| v.len()).map_err(|e| e.code.as_str().to_string())})
                }
                "find_in_document" => {
                    let q = FindQuery::literal(req["pattern"].as_str().unwrap_or(""));
                    let r = app.find_in_document(DocHandle::new(num("doc")), &q);
                    json!({"op": op, "result": r.map(|v| v.len()).map_err(|e| e.code.as_str().to_string())})
                }
                "replace_in_document" => {
                    let q = FindQuery::literal(req["pattern"].as_str().unwrap_or(""));
                    let r = app.replace_in_document(DocHandle::new(num("doc")), &q, req["replacement"].as_str().unwrap_or(""), ReplaceScope::All);
                    json!({"op": op, "result": r.map(|v| v.len()).map_err(|e| e.code.as_str().to_string())})
                }
                "highlight" => {
                    let r = app.highlight(DocHandle::new(num("doc")), ByteRange { start: 0, end: req["end"].as_u64().unwrap_or(0) as u32 }, Duration::from_millis(100));
                    json!({"op": op, "result": r.map(|b| b.tokens.len()).map_err(|e| e.code.as_str().to_string())})
                }
                "save_document" => {
                    let r = app.save_document(DocHandle::new(num("doc")));
                    json!({"op": op, "result": r.map(|rep| rep.bytes_written).map_err(|e| e.code.as_str().to_string())})
                }
                "poll_events" => {
                    let evs = app.poll_events(Duration::ZERO);
                    json!({"op": op, "result": evs.len()})
                }
                "close_project" => {
                    let r = app.close_project(ProjectHandle::new(num("project")), DirtyPolicy::Discard);
                    json!({"op": op, "result": r.map(|rep| rep.closed).map_err(|e| e.code.as_str().to_string())})
                }
                _ => json!({"op": op, "error": "E_UNSUPPORTED: unknown op"}),
            }
        }
        let root_s = root.to_string_lossy().into_owned();
        let main_s = main_path.to_string_lossy().into_owned();
        let seq: Vec<Value> = vec![
            json!({"op": "open_project", "root": root_s}),
        ];
        let t0 = Instant::now();
        let open_resp = dispatch(&app2, &seq[0]);
        let project2 = open_resp["result"]["Ok"].as_u64().unwrap_or_else(|| panic!("serde open_project resp={}", open_resp));
        for _ in 0..100 {
            if app2.poll_events(Duration::from_millis(10)).iter().any(|e| matches!(e, scode_app::AppEvent::IndexReady { complete: true, .. })) { break; }
        }
        let doc_resp = dispatch(&app2, &json!({"op": "open_document", "project": project2, "path": main_s}));
        let doc2 = doc_resp["result"]["Ok"].as_u64().expect("serde open_document");
        let docs_resp = dispatch(&app2, &json!({"op": "documents", "project": project2}));
        let len_bytes = docs_resp["result"].as_array().and_then(|a| a.iter().find(|d| d["handle"].as_u64() == Some(doc2))).map(|d| d["lenBytes"].as_u64().unwrap_or(0)).unwrap_or(0);
        let hl = dispatch(&app2, &json!({"op": "highlight", "doc": doc2, "end": len_bytes}));
        let ae = dispatch(&app2, &json!({"op": "apply_edits", "doc": doc2, "edits": [{"startUtf16": 0, "endUtf16": 0, "newText": "// serde\n"}]}));
        let fi = dispatch(&app2, &json!({"op": "find_in_document", "doc": doc2, "pattern": "helper"}));
        let re = dispatch(&app2, &json!({"op": "replace_in_document", "doc": doc2, "pattern": "helper", "replacement": "renamedHelper"}));
        let sa = dispatch(&app2, &json!({"op": "save_document", "doc": doc2}));
        let po = dispatch(&app2, &json!({"op": "poll_events"}));
        let cl = dispatch(&app2, &json!({"op": "close_project", "project": project2}));
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!("SERD1 open={} doc={} hl={} apply={} find={} replace={} save={} poll={} close={} total_ops_ms={:.3}", open_resp, doc_resp, hl, ae, fi, re, sa, po, cl, total_ms);
        assert_eq!(cl["result"]["Ok"], json!(true));
    }
    println!("CLASSIFY_DONE");
}
