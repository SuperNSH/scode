//! Fault suite through the real `Supervisor`: every hostile archive gets one structured
//! reply (never a timeout, never a crash), the process keeps serving, and it is gone after
//! `close()`.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_archive::caps;
use scode_proto::ErrorCode;
use scode_service::ipc::Op;
use scode_service::ipc::Reply;
use scode_service::supervisor::{ServiceState, Supervisor};

fn open(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
) -> scode_service::ipc::Delivered {
    req(supervisor, handle, Op::Open, serde_json::json!({})).expect("reply")
}

#[test]
fn f1_zip_bomb_output_is_bounded_by_the_size_caps() {
    let dir = scratch("bomb");
    let supervisor = Supervisor::new(config(&dir));
    let zeros = vec![0u8; 16 << 20];
    let bytes = build(&[RawEntry::deflated("bomb.bin", &zeros)], b"");
    let handle = spawn(&supervisor, doc(&dir, "bomb.zip", &bytes)).unwrap();
    let opened = open(&supervisor, &handle);
    assert!(matches!(opened.reply, Reply::Ok(_)), "{:?}", opened.reply);
    let started = Instant::now();
    let reply = req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": "/bomb.bin", "len": 64 * 1024}),
    )
    .expect("reply");
    let elapsed = started.elapsed();
    let Reply::Ok(frame) = &reply.reply else {
        panic!("a file of zeros is legitimate: {:?}", reply.reply);
    };
    assert_eq!(frame.result["len"], 64 * 1024);
    assert_eq!(reply.pixels.len(), 64 * 1024);
    assert!(
        elapsed < Duration::from_secs(2),
        "answered after {elapsed:?}"
    );
    eprintln!("f1: first 64 KiB of a 16 MiB zero file in {elapsed:?}");
    assert_eq!(handle.state(), ServiceState::Active);
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(
        status["decompressed"],
        64 * 1024,
        "only what was asked for was inflated"
    );
    assert_eq!(
        status["threads"],
        serde_json::Value::Null,
        "unreadable under Landlock: {status}"
    );
    assert_gone(&supervisor, &handle, true);
}

#[test]
fn f2_150k_entries_refused_at_open() {
    let dir = scratch("entries");
    let supervisor = Supervisor::new(config(&dir));
    let entries: Vec<RawEntry> = (0..150_000)
        .map(|i| RawEntry::stored(&format!("f{i}"), b""))
        .collect();
    let handle = spawn(&supervisor, doc(&dir, "many.zip", &build(&entries, b""))).unwrap();
    let started = Instant::now();
    let reply = open(&supervisor, &handle);
    let error = err(&reply);
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert!(
        error.detail.as_deref().unwrap().contains("100001 > 100000"),
        "{error:?}"
    );
    eprintln!("f2: refused in {:?}", started.elapsed());
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["entries"], 0);
    assert_gone(&supervisor, &handle, true);
}

#[test]
fn f3_64_kib_name_refused_at_open() {
    let dir = scratch("name");
    let supervisor = Supervisor::new(config(&dir));
    let mut long = RawEntry::stored("", b"");
    long.name = vec![b'n'; 65_535];
    let handle = spawn(&supervisor, doc(&dir, "long.zip", &build(&[long], b""))).unwrap();
    let error = err(&open(&supervisor, &handle));
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert!(
        error.detail.as_deref().unwrap().contains("65535 > 4096"),
        "{error:?}"
    );
    assert_gone(&supervisor, &handle, true);
}

#[test]
fn f4_traversal_names_listed_but_read_is_permission() {
    let dir = scratch("slip");
    let supervisor = Supervisor::new(config(&dir));
    let bytes = build(
        &[
            RawEntry::stored("../x", b"up"),
            RawEntry::stored("/etc/passwd", b"root"),
            RawEntry::stored("C:\\x", b"drive"),
            RawEntry::stored("safe.txt", b"fine"),
        ],
        b"",
    );
    let handle = spawn(&supervisor, doc(&dir, "slip.zip", &bytes)).unwrap();
    assert_eq!(ok(&open(&supervisor, &handle))["entries"], 4);
    let root = ok(&req(&supervisor, &handle, Op::List, serde_json::json!({})).unwrap());
    let paths: Vec<&str> = root["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["/..", "/C:", "/etc", "/safe.txt"]);
    for path in ["/../x", "/etc/passwd", "C:\\x", "/C:/x", "..\\x"] {
        let reply = req(
            &supervisor,
            &handle,
            read(),
            serde_json::json!({"path": path}),
        )
        .unwrap();
        let error = err(&reply);
        assert_eq!(error.code, ErrorCode::Permission, "{path}: {error:?}");
        assert!(reply.pixels.is_empty());
    }
    let fine = req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": "/safe.txt"}),
    )
    .unwrap();
    assert_eq!(fine.pixels, b"fine");
    assert_eq!(ok(&fine)["len"], 4);
    assert_gone(&supervisor, &handle, true);
}

#[test]
fn f5_read_past_eof_is_empty_and_len_past_cap_is_parse() {
    let dir = scratch("eof");
    let supervisor = Supervisor::new(config(&dir));
    let payload: Vec<u8> = (0..100_000u32).map(|i| (i % 7) as u8).collect();
    let bytes = build(&[RawEntry::deflated("p.bin", &payload)], b"");
    let handle = spawn(&supervisor, doc(&dir, "p.zip", &bytes)).unwrap();
    open(&supervisor, &handle);
    let past = req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": "/p.bin", "offset": 100_000}),
    )
    .unwrap();
    let result = ok(&past);
    assert_eq!(result["len"], 0);
    assert_eq!(result["eof"], true);
    assert_eq!(result["total"], 100_000);
    assert!(past.pixels.is_empty());
    let way_past = req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": "/p.bin", "offset": u64::MAX}),
    )
    .unwrap();
    assert_eq!(ok(&way_past)["len"], 0);
    let tail = req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": "/p.bin", "offset": 99_990, "len": 64 * 1024}),
    )
    .unwrap();
    assert_eq!(tail.pixels, &payload[99_990..]);
    assert_eq!(ok(&tail)["len"], 10);
    assert_eq!(ok(&tail)["eof"], true);

    for params in [
        serde_json::json!({"path": "/p.bin", "len": 16 * 1024 * 1024 + 1}),
        serde_json::json!({"path": "/p.bin", "len": -1}),
        serde_json::json!({"path": "/p.bin", "len": "64"}),
        serde_json::json!({"path": "/p.bin", "offset": -1}),
        serde_json::json!({"path": "/p.bin", "offset": 1.5}),
        serde_json::json!({}),
    ] {
        let reply = req(&supervisor, &handle, read(), params.clone()).unwrap();
        let error = err(&reply);
        assert_eq!(error.code, ErrorCode::Parse, "{params}: {error:?}");
    }
    let reply = req(
        &supervisor,
        &handle,
        Op::List,
        serde_json::json!({"limit": 5001}),
    )
    .unwrap();
    assert_eq!(err(&reply).code, ErrorCode::Parse);
    let page = ok(&req(
        &supervisor,
        &handle,
        Op::List,
        serde_json::json!({"limit": 5000}),
    )
    .unwrap());
    assert_eq!(page["len"], 1);
    assert_gone(&supervisor, &handle, true);
}

#[test]
fn f6_nested_archive_listed_and_read_verbatim() {
    let dir = scratch("nested");
    let supervisor = Supervisor::new(config(&dir));
    let inner = zip_bytes(&[("inner.txt", false, b"inner data")], b"inner comment");
    let bytes = build(
        &[
            RawEntry::stored("outer.txt", b"outer"),
            RawEntry::stored("nested/inner.zip", &inner),
        ],
        b"",
    );
    let handle = spawn(&supervisor, doc(&dir, "outer.zip", &bytes)).unwrap();
    assert_eq!(ok(&open(&supervisor, &handle))["entries"], 2);
    let page = ok(&req(
        &supervisor,
        &handle,
        Op::List,
        serde_json::json!({"path": "/nested"}),
    )
    .unwrap());
    assert_eq!(page["entries"][0]["path"], "/nested/inner.zip");
    assert_eq!(page["entries"][0]["size"], inner.len());
    let reply = req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": "/nested/inner.zip", "len": 1 << 20}),
    )
    .unwrap();
    assert_eq!(reply.pixels, inner);
    assert_eq!(ok(&reply)["len"], inner.len() as u64);
    assert!(reply.pixels.starts_with(b"PK\x03\x04"));
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["entries"], 2, "inner archive never opened");
    assert_gone(&supervisor, &handle, true);
}

#[test]
fn f7_non_zip_and_wrong_params_are_structured_and_service_survives() {
    let dir = scratch("nonzip");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, doc(&dir, "a.zip", b"not a zip at all, really")).unwrap();
    let before = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(before["entries"], 0);
    let list_before = req(&supervisor, &handle, Op::List, serde_json::json!({})).unwrap();
    assert_eq!(err(&list_before).code, ErrorCode::Parse);
    let error = err(&open(&supervisor, &handle));
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.contains("signature"), "{error:?}");
    let tree_reply = req(&supervisor, &handle, tree(), serde_json::json!({})).unwrap();
    assert_eq!(err(&tree_reply).code, ErrorCode::Parse);
    let close = ok(&req(&supervisor, &handle, Op::Close, serde_json::json!({})).unwrap());
    assert_eq!(close, serde_json::json!({}));
    assert!(
        supervisor.quarantined().is_empty(),
        "{:?}",
        supervisor.quarantined()
    );

    let good = zip_bytes(&[("a/b.txt", false, b"content")], b"c");
    let handle2 = spawn(&supervisor, doc(&dir, "good.zip", &good)).unwrap();
    let opened = ok(&open(&supervisor, &handle2));
    assert_eq!(opened["entries"], 1);
    assert_eq!(opened["comment"], "c");
    assert_eq!(opened["truncated"], false);
    let page = ok(&req(
        &supervisor,
        &handle2,
        Op::List,
        serde_json::json!({"path": "/a"}),
    )
    .unwrap());
    assert_eq!(page["path"], "/a");
    assert_eq!(page["entries"][0]["path"], "/a/b.txt");
    assert_eq!(page["eof"], true);
    let skeleton = ok(&req(&supervisor, &handle2, tree(), serde_json::json!({})).unwrap());
    assert_eq!(skeleton["directories"], serde_json::json!(["/a"]));
    assert_eq!(skeleton["truncated"], false);
    let read = req(
        &supervisor,
        &handle2,
        read(),
        serde_json::json!({"path": "/a/b.txt"}),
    )
    .unwrap();
    assert_eq!(read.pixels, b"content");
    assert!(matches!(read.reply, Reply::Ok(_)));
    assert!(read.pixel_header().is_none(), "no pixels on a text service");
    assert_gone(&supervisor, &handle2, false);
    assert_gone(&supervisor, &handle, true);
}

#[test]
fn f8_reply_budget_cuts_pages_that_cannot_be_shown_at_once() {
    let dir = scratch("budget");
    let supervisor = Supervisor::new(config(&dir));
    let padding = "p".repeat(4000);
    let mut entries: Vec<RawEntry> = (0..3000)
        .map(|i| RawEntry::stored(&format!("{padding}_{i}.txt"), &[]))
        .collect();
    let short: Vec<RawEntry> = (0..3000)
        .map(|i| {
            RawEntry::stored(
                &format!("very_long_entry_name_number_{i}_padding_padding_padding.txt"),
                &[],
            )
        })
        .collect();
    entries.extend((0..40).map(|i| RawEntry::stored(&format!("dir{i}/"), &[])));
    let handle = spawn(&supervisor, doc(&dir, "pages.zip", &build(&entries, b""))).unwrap();
    open(&supervisor, &handle);
    let mut offset = 0usize;
    let mut pages = 0;
    loop {
        let page = ok(&req(
            &supervisor,
            &handle,
            Op::List,
            serde_json::json!({"offset": offset, "limit": 5000}),
        )
        .unwrap());
        let len = page["len"].as_u64().unwrap() as usize;
        assert!(len > 0);
        offset += len;
        pages += 1;
        if page["eof"] == true {
            break;
        }
    }
    assert_eq!(offset, 3040);
    assert!(pages > 1, "budget cut the page");
    let handle2 = spawn(&supervisor, doc(&dir, "short.zip", &build(&short, b""))).unwrap();
    open(&supervisor, &handle2);
    let page = ok(&req(
        &supervisor,
        &handle2,
        Op::List,
        serde_json::json!({"offset": 0, "limit": 5000}),
    )
    .unwrap());
    assert_eq!(page["len"], 3000);
    assert_eq!(page["eof"], true);
    let skeleton = ok(&req(&supervisor, &handle, tree(), serde_json::json!({})).unwrap());
    assert_eq!(skeleton["nodes"], 40);
    assert_eq!(skeleton["directories"].as_array().unwrap().len(), 40);
    assert_eq!(skeleton["truncated"], false);
    assert_gone(&supervisor, &handle2, false);
    assert_gone(&supervisor, &handle, true);
}

fn assert_gone(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
    last: bool,
) {
    assert_eq!(handle.state(), ServiceState::Active);
    supervisor.close(handle).expect("close");
    assert!(
        wait_until(Duration::from_secs(2), || handle.reaped()),
        "not reaped"
    );
    assert!(
        !proc_exists(handle.pid()),
        "pid {} still exists",
        handle.pid()
    );
    assert_eq!(handle.state(), ServiceState::Closed);
    assert!(
        supervisor.quarantined().is_empty(),
        "{:?}",
        supervisor.quarantined()
    );
    if last {
        assert!(wait_until(Duration::from_secs(2), || supervisor
            .stats()
            .threads_alive
            == 0));
        assert_eq!(supervisor.stats().active, 0);
    }
}

#[test]
fn f_multibyte_comment_arrives_whole() {
    let dir = scratch("comment");
    let supervisor = Supervisor::new(config(&dir));
    let mut comment = vec![b'a'; caps::MAX_COMMENT - 4];
    comment.extend_from_slice("é".as_bytes());
    let bytes = zip_bytes(&[("a.txt", false, b"content")], &comment);
    let handle = spawn(&supervisor, doc(&dir, "comment.zip", &bytes)).unwrap();
    let opened = open(&supervisor, &handle);
    let Reply::Ok(frame) = &opened.reply else {
        panic!("a comment at the cap refused: {:?}", opened.reply);
    };
    assert_eq!(frame.result["commentTruncated"], false, "{}", frame.result);
    let text = frame.result["comment"].as_str().unwrap();
    assert_eq!(text.len(), comment.len());
    assert!(text.ends_with('é'));
    assert_eq!(handle.state(), ServiceState::Active);
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}
