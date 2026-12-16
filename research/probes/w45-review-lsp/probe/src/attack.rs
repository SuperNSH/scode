
use crate::{mock_setup, wait_ready};
use scode_lsp::features::{DiagnosticOut, FileOps};
use scode_lsp::server::DiagnosticsStore;
use scode_proto::{DocId, LineCol, LineColRange};
use std::sync::Arc;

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

pub fn scenario_diaggen2() {
    let canonical = "file:///my%20file.rs";
    let distinct = "file:///my%2efile.rs";
    let store = DiagnosticsStore::new();
    store.publish("mock", canonical, None, vec![diag()]);
    store.publish("mock", distinct, None, vec![diag()]);
    store.publish("other", "file:///my file.rs", None, vec![diag()]);
    let queries = [
        canonical,
        "file:///my file.rs",
        "FILE:///my%20file.rs",
        "file:///x/../my%20file.rs",
        "file://localhost/my%20file.rs",
        distinct,
        "file:///my%2Efile.rs",
        "file:///x/../my%2efile.rs",
        "file:///x/../my%2Efile.rs",
        "not a uri",
        "file:///never.rs",
    ];
    for q in queries {
        println!(
            "diaggen2 q={q:?} gen_mock={} gen_other={} uri_gen={} snap={} has={}",
            store.generation("mock", q),
            store.generation("other", q),
            store.uri_generation(q),
            store.snapshot(q).len(),
            store.has_entry(q)
        );
    }
    store.publish("mock", "file:///my file.rs", None, vec![diag()]);
    store.publish("mock", "FILE:///my%20file.rs", None, vec![diag()]);
    println!(
        "diaggen2 after2aliaspub gen_canon={} gen_space={} gen_distinct={} gen_unknown_server={}",
        store.generation("mock", canonical),
        store.generation("mock", "file:///my file.rs"),
        store.generation("mock", distinct),
        store.generation("nope", canonical)
    );
    let solo = DiagnosticsStore::new();
    solo.publish("mock", canonical, None, vec![diag()]);
    let mut mismatches = 0u64;
    for q in queries {
        if solo.generation("mock", q) != solo.uri_generation(q) {
            mismatches += 1;
            println!("diaggen2 MISMATCH q={q:?} gen={} uri_gen={}", solo.generation("mock", q), solo.uri_generation(q));
        }
    }
    println!("diaggen2 solo mismatches={mismatches} of {}", queries.len());
    let unp = DiagnosticsStore::new();
    unp.publish("mock", "not a uri", None, vec![diag()]);
    println!(
        "diaggen2 unparseable gen={} uri_gen={} snap={}",
        unp.generation("mock", "not a uri"),
        unp.uri_generation("not a uri"),
        unp.snapshot("not a uri").len()
    );
}

pub fn scenario_genrace() {
    let store = Arc::new(DiagnosticsStore::new());
    let aliases = ["file:///race%20file.rs", "file:///race file.rs", "FILE:///race%20file.rs"];
    let canonical = aliases[0];
    store.publish("mock", canonical, None, vec![diag()]);
    let base_gen = store.generation("mock", canonical);
    let mut handles = Vec::new();
    for t in 0..4u64 {
        let store_c = Arc::clone(&store);
        let alias = aliases[(t % 3) as usize];
        handles.push(std::thread::spawn(move || {
            for _ in 0..250 {
                store_c.publish("mock", alias, None, vec![diag()]);
            }
            0u64
        }));
    }
    for _ in 0..2u64 {
        let store_c = Arc::clone(&store);
        handles.push(std::thread::spawn(move || {
            let mut bad = 0u64;
            for _ in 0..2000 {
                let g1 = store_c.generation("mock", canonical);
                let g2 = store_c.generation("mock", "file:///race file.rs");
                if g2 < g1 {
                    bad += 1;
                }
            }
            bad
        }));
    }
    let mut bad_total = 0u64;
    for (i, h) in handles.into_iter().enumerate() {
        let r = h.join().unwrap();
        if i >= 4 {
            bad_total += r;
        }
    }
    println!(
        "genrace final gen_canon={} gen_space={} uri_gen={} expected={} reader_bad={bad_total}",
        store.generation("mock", canonical),
        store.generation("mock", "file:///race file.rs"),
        store.uri_generation(canonical),
        base_gen + 1000
    );
}

pub fn scenario_fileopsdisk() {
    let (_record, client, rt) = mock_setup("fileopsdisk");
    let root = crate::tmpdir().join("fileopsdisk");
    std::fs::create_dir_all(&root).unwrap();
    let space_uri = format!("file://{}/disk ops.rs", root.display());
    let canon_uri = format!("file://{}/disk%20ops.rs", root.display());
    let upper_uri = canon_uri.replacen("file://", "FILE://", 1);
    let doc = DocId::new(9941);
    let opened = client.open_document(doc, &space_uri, "rust", "fn main() {}
");
    println!("fileopsdisk open(space) ok={} uri={:?}", opened.is_ok(), opened.as_ref().map(|o| o.uri.to_string()));
    wait_ready(&client, "mock");
    std::thread::sleep(std::time::Duration::from_millis(200));
    let ops = client.file_ops();
    let disk_path = root.join("disk ops.rs");
    println!("fileopsdisk before disk_exists={}", disk_path.exists());
    let r_create_space = ops.create_file(&space_uri);
    println!("fileopsdisk create(space)={r_create_space:?} disk_exists={}", disk_path.exists());
    let r_create_canon = ops.create_file(&canon_uri);
    println!("fileopsdisk create(canon)={r_create_canon:?}");
    let r_create_upper = ops.create_file(&upper_uri);
    println!("fileopsdisk create(FILE)={r_create_upper:?}");
    let r_delete_space = ops.delete_file(&space_uri);
    println!("fileopsdisk delete(space)={r_delete_space:?} disk_exists={}", disk_path.exists());
    let r_create2 = ops.create_file(&canon_uri);
    println!("fileopsdisk recreate(canon)={r_create2:?} disk_exists={}", disk_path.exists());
    let moved_path = root.join("moved.rs");
    let canon_moved = format!("file://{}/moved.rs", root.display());
    let r_rename_canon = ops.rename_file(&canon_uri, &canon_moved);
    println!("fileopsdisk rename(canon->moved)={r_rename_canon:?} moved_exists={} disk_exists={}", moved_path.exists(), disk_path.exists());
    println!("fileopsdisk version_of(space) after disk ops={:?}", ops.version_of(&space_uri));
    drop(ops);
    drop(client);
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
}

pub fn scenario_prepfalse() {
    use scode_proto::LineCol;
    use std::time::Duration;
    for mode in ["false", "true", "objfalse", "objtrue", "range", "null"] {
        let dir = crate::tmpdir().join(format!("prepfalse-{mode}"));
        std::fs::create_dir_all(&dir).unwrap();
        let py = "/usr/bin/python3";
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../fake_server.py");
        let mut recipe = scode_lsp::router::Recipe::new("fake", py, &["rust"]);
        recipe.args = vec![script.into()];
        recipe.env.insert("FAKE_PREPARE".into(), mode.into());
        let mut recipes = scode_lsp::router::Recipes::empty();
        recipes.upsert(recipe);
        let mut config = scode_lsp::ClientConfig::new(dir.clone());
        config.recipes = recipes;
        config.supervisor_config.backoff_base = Duration::from_millis(20);
        config.supervisor_config.init_timeout = Duration::from_secs(5);
        config.supervisor_config.request_timeout = Duration::from_secs(5);
        config.request_timeout = Duration::from_secs(5);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let client = Arc::new(scode_lsp::Client::start(config, scode_lsp::WorkspaceTrust::Trusted, rt.handle().clone()).unwrap());
        let doc = DocId::new(9951);
        let opened = client.open_document(doc, "file:///prep.rs", "rust", "hello world\n");
        wait_ready(&client, "fake");
        let res = rt.block_on(client.prepare_rename(doc, LineCol::new(0, 3)));
        println!("prepfalse mode={mode} open_ok={} prepare_rename={res:?}", opened.is_ok());
        drop(client);
        rt.shutdown_timeout(Duration::from_secs(2));
    }
}
