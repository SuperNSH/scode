//! Audit v3 (H10, H3, M21–M23, LOWs, Improvement #6) against the live reader and the real binary.

mod common;

use std::time::{Duration, Instant};

use common::*;
use scode_archive::caps;
use scode_archive::listing::Listing;
use scode_archive::zip::{Budget, Cache, read_directory, read_entry, read_entry_with};
use scode_proto::ErrorCode;
use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{ServiceState, Supervisor};

fn rss_kib() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/statm").unwrap();
    stat.split_whitespace()
        .nth(1)
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0)
        * 4
}

#[test]
fn h10_wide_deep_zip_trees_index_in_memory_linear_in_the_directory() {
    let chain = "a/".repeat(2000);
    let entries: Vec<RawEntry> = (0..100)
        .map(|i| RawEntry::stored(&format!("e{i}/{chain}file.bin"), b""))
        .collect();
    let bytes = build(&entries, b"");
    let archive = read_directory(&bytes[..]).unwrap();
    let before = rss_kib();
    let started = Instant::now();
    let listing = Listing::build(&archive.entries).unwrap();
    let grown = rss_kib().saturating_sub(before);
    eprintln!(
        "h10: 100 entries × 2001 distinct folders, index grew {grown} KiB in {:?}",
        started.elapsed()
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(
        grown < 32 * 1024,
        "the directory index grew {grown} KiB for 0.8 MiB of names (200 001 folders at ~90 B)"
    );
    let page = listing
        .list(&archive.entries, &format!("/e7/{chain}"), 0, 10)
        .unwrap();
    assert_eq!(page["total"], 1);
    assert_eq!(page["entries"][0]["path"], format!("/e7/{chain}file.bin"));
    let root = listing.tree("/").unwrap();
    assert_eq!(
        root["truncated"], true,
        "400-byte paths × 200 001 nodes exceed the reply budget"
    );
    assert!(root["nodes"].as_u64().unwrap() > 1000, "{root}");
    assert!(root.to_string().len() < caps::REPLY_BUDGET + 4096);
    let e0 = listing.tree("/e0").unwrap();
    assert_eq!(e0["nodes"], 2000);
    assert_eq!(
        e0["directories"][1999],
        format!("/e0/{}", chain.trim_end_matches('/'))
    );
    drop(listing);
    drop(archive);
}

#[test]
fn h10_deep_and_wide_trees_are_refused_or_listed_quickly_through_the_service() {
    let dir = scratch("h10");
    let supervisor = Supervisor::new(config(&dir));
    let chain = "a/".repeat(200);
    let mut entries: Vec<RawEntry> = (0..3000)
        .map(|i| RawEntry::stored(&format!("e{i}/{chain}file{i}.bin"), b""))
        .collect();
    entries.extend((0..1500).map(|i| RawEntry::stored(&format!("wide/{i}/"), &[])));
    let handle = spawn(&supervisor, doc(&dir, "deep.zip", &build(&entries, b""))).unwrap();
    let started = Instant::now();
    let opened = req(&supervisor, &handle, Op::Open, serde_json::json!({})).unwrap();
    assert!(matches!(opened.reply, Reply::Ok(_)), "{:?}", opened.reply);
    let subtree = req(
        &supervisor,
        &handle,
        tree(),
        serde_json::json!({"path": "/e5"}),
    )
    .unwrap();
    let Reply::Ok(frame) = &subtree.reply else {
        panic!("tree: {:?}", subtree.reply);
    };
    eprintln!(
        "h10: open + tree of /e5 (200-deep) in {:?}, {} nodes",
        started.elapsed(),
        frame.result["nodes"]
    );
    assert_eq!(frame.result["nodes"], 200);
    assert_eq!(frame.result["truncated"], false);
    let dirs = frame.result["directories"].as_array().unwrap();
    assert_eq!(dirs.len(), 200);
    assert_eq!(dirs[0], "/e5/a");
    assert_eq!(dirs[1], "/e5/a/a");
    assert_eq!(
        dirs[199],
        format!("/e5/{}", "a/".repeat(200).trim_end_matches('/'))
    );
    let root = req(&supervisor, &handle, tree(), serde_json::json!({})).unwrap();
    let Reply::Ok(root) = &root.reply else {
        panic!("root tree: {:?}", root.reply);
    };
    eprintln!(
        "h10: root tree {} bytes, nodes {}, truncated {}",
        root.result.to_string().len(),
        root.result["nodes"],
        root.result["truncated"]
    );
    assert_eq!(root.result["truncated"], true);
    assert!(
        root.result["nodes"].as_u64().unwrap() > 1000,
        "{}",
        root.result["nodes"]
    );
    let wide = ok(&req(
        &supervisor,
        &handle,
        Op::List,
        serde_json::json!({"path": "/", "limit": 5000}),
    )
    .unwrap());
    assert_eq!(wide["total"], 3001);
    assert_eq!(wide["entries"][3000]["path"], "/wide");
    let inside = ok(&req(
        &supervisor,
        &handle,
        Op::List,
        serde_json::json!({"path": "/wide", "limit": 5000}),
    )
    .unwrap());
    assert_eq!(inside["total"], 1500);
    assert_eq!(inside["entries"][0]["path"], "/wide/0");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(handle.state(), ServiceState::Active);
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
    assert!(wait_until(Duration::from_secs(2), || handle.reaped()));
}

#[test]
fn m21_a_tree_nested_past_the_json_depth_limit_answers() {
    let dir = scratch("m21");
    let supervisor = Supervisor::new(config(&dir));
    let path = "d/".repeat(100);
    let entries = vec![
        RawEntry::stored(&format!("{path}leaf.txt"), b"x"),
        RawEntry::stored(&path, &[]),
    ];
    let handle = spawn(&supervisor, doc(&dir, "deep.zip", &build(&entries, b""))).unwrap();
    assert!(matches!(
        open_archive(&supervisor, &handle).reply,
        Reply::Ok(_)
    ));
    let tree = req(&supervisor, &handle, tree(), serde_json::json!({})).unwrap();
    let Reply::Ok(frame) = &tree.reply else {
        panic!("tree of a 100-deep archive: {:?}", tree.reply);
    };
    let dirs = frame.result["directories"].as_array().unwrap();
    assert_eq!(dirs.len(), 100);
    assert_eq!(dirs[99], format!("/{}", path.trim_end_matches('/')));
    let leaf = req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": format!("/{path}leaf.txt")}),
    )
    .unwrap();
    assert_eq!(leaf.pixels, b"x");
    assert_eq!(handle.state(), ServiceState::Active);
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}

#[test]
fn h3_tree_with_escaped_names_and_a_control_character_comment_arrives_whole() {
    let dir = scratch("h3");
    let supervisor = Supervisor::new(config(&dir));
    let name = "q\"uo'te\n\t\u{1}\u{1f}";
    let mut entries: Vec<RawEntry> = (0..2000)
        .map(|i| RawEntry::stored(&format!("{name}{i}/"), &[]))
        .collect();
    entries.push(RawEntry::stored("plain.txt", b"p"));
    let comment: Vec<u8> = (0..60 * 1024).map(|i| (i % 32) as u8 + 1).collect();
    let handle = spawn(
        &supervisor,
        doc(&dir, "esc.zip", &build(&entries, &comment)),
    )
    .unwrap();
    let opened = open_archive(&supervisor, &handle);
    let Reply::Ok(frame) = &opened.reply else {
        panic!("open: {:?}", opened.reply);
    };
    assert_eq!(frame.result["commentTruncated"], false, "{}", frame.result);
    assert_eq!(
        frame.result["comment"].as_str().unwrap().len(),
        comment.len()
    );
    let tree = req(&supervisor, &handle, tree(), serde_json::json!({})).unwrap();
    let Reply::Ok(frame) = &tree.reply else {
        panic!("tree: {:?}", tree.reply);
    };
    eprintln!("h3: tree reply {} bytes", frame.result.to_string().len());
    eprintln!(
        "h3: first dirs {:?}",
        &frame.result["directories"].as_array().unwrap()[..3]
    );
    assert_eq!(frame.result["nodes"], 2000);
    assert_eq!(frame.result["truncated"], false);
    let dirs = frame.result["directories"].as_array().unwrap();
    assert_eq!(dirs.len(), 2000);
    assert!(dirs[0].as_str().unwrap().contains("q\"uo'te\n\t\u{1}"));
    assert!(dirs[0].as_str().unwrap().contains("\u{1f}"));
    let page = ok(&req(
        &supervisor,
        &handle,
        Op::List,
        serde_json::json!({"path": "/", "limit": 5000}),
    )
    .unwrap());
    assert_eq!(
        page["eof"], true,
        "{} entries, eof {}",
        page["len"], page["eof"]
    );
    assert_eq!(page["total"], 2001);
    assert_eq!(handle.state(), ServiceState::Active);
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}

#[test]
fn m22_sequential_reads_of_a_deflated_entry_keep_the_inflate_position() {
    let payload: Vec<u8> = (0..8 << 20).map(|i| (i * 7 % 251) as u8).collect();
    let bytes = build(&[RawEntry::deflated("seq.bin", &payload)], b"");
    let archive = read_directory(&bytes[..]).unwrap();
    let entry = &archive.entries[0];
    let mut budget = Budget::default();
    let mut cache = Cache::default();
    let started = Instant::now();
    let mut offset = 0u64;
    let mut pages = 0;
    while offset < payload.len() as u64 {
        let read = read_entry_with(
            &bytes[..],
            archive.len,
            entry,
            offset,
            64 * 1024,
            &mut budget,
            &mut cache,
        )
        .unwrap();
        assert_eq!(
            &read.bytes[..],
            &payload[offset as usize..offset as usize + read.bytes.len()]
        );
        offset += read.bytes.len() as u64;
        pages += 1;
    }
    eprintln!(
        "m22: {pages} × 64 KiB pages, budget produced {} in {:?}",
        budget.produced,
        started.elapsed()
    );
    assert_eq!(pages, 128);
    assert_eq!(
        budget.produced,
        payload.len() as u64,
        "each byte inflated once"
    );

    let dir = scratch("m22");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, doc(&dir, "seq.zip", &bytes)).unwrap();
    open_archive(&supervisor, &handle);
    for i in 0..8u64 {
        let page = req(
            &supervisor,
            &handle,
            read(),
            serde_json::json!({"path": "/seq.bin", "offset": i * (1 << 20), "len": 1 << 20}),
        )
        .unwrap();
        let Reply::Ok(_) = &page.reply else {
            panic!("read {i} MiB: {:?}", page.reply);
        };
        assert_eq!(page.pixels.len(), 1 << 20);
    }
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["decompressed"], 8 << 20);
    let back = req(
        &supervisor,
        &handle,
        read(),
        serde_json::json!({"path": "/seq.bin", "offset": 10, "len": 5}),
    )
    .unwrap();
    assert_eq!(&back.pixels[..], &payload[10..15]);
    assert_eq!(handle.state(), ServiceState::Active);
    assert!(supervisor.quarantined().is_empty());
    supervisor.close(&handle).unwrap();
}

#[test]
fn m23_a_file_starting_with_megabytes_of_zeros_reads() {
    let mut data = vec![0u8; 2 << 20];
    data.extend_from_slice(b"tail after zeros");
    let bytes = build(&[RawEntry::deflated("zeros.bin", &data)], b"");
    let archive = read_directory(&bytes[..]).unwrap();
    let read = read_entry(
        &bytes[..],
        archive.len,
        &archive.entries[0],
        0,
        1 << 20,
        &mut Budget::default(),
    )
    .unwrap();
    assert_eq!(read.bytes.len(), 1 << 20);
    assert!(read.bytes.iter().all(|&b| b == 0));
}

#[test]
fn low_truncated_deflate_is_a_parse_error_not_short_data() {
    let mut cut = RawEntry::deflated("t.bin", TEXT_REPEAT);
    cut.compressed.truncate(cut.compressed.len() - 5);
    let bytes = build(&[cut], b"");
    let archive = read_directory(&bytes[..]).unwrap();
    let result = read_entry(
        &bytes[..],
        archive.len,
        &archive.entries[0],
        0,
        1 << 20,
        &mut Budget::default(),
    );
    let error = result.expect_err("a truncated deflate stream answered with short data");
    assert_eq!(error.code, ErrorCode::Parse, "{error:?}");
}

const TEXT_REPEAT: &[u8] = b"hello archive\n";

#[test]
fn low_a_file_next_to_a_folder_of_the_same_name_is_readable() {
    let bytes = build(
        &[
            RawEntry::stored("a/", &[]),
            RawEntry::stored("a", b"the file"),
            RawEntry::stored("a/inner", b"inner"),
            RawEntry::stored("b", b"b file"),
            RawEntry::stored("b/", &[]),
        ],
        b"",
    );
    let archive = read_directory(&bytes[..]).unwrap();
    let listing = Listing::build(&archive.entries).unwrap();
    for (path, expected) in [("/a", "the file"), ("/b", "b file"), ("/a/inner", "inner")] {
        let (_, read) = listing
            .read(
                &bytes[..],
                &archive,
                path,
                0,
                100,
                &mut Budget::default(),
                &mut Cache::default(),
            )
            .unwrap_or_else(|error| panic!("{path}: {error:?}"));
        assert_eq!(read.bytes, expected.as_bytes(), "{path}");
    }
    let root = listing.list(&archive.entries, "/", 0, 100).unwrap();
    let paths: Vec<&str> = root["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["/a", "/b", "/a", "/b"]);
}

#[test]
fn improvement6_list_pages_skip_without_building_the_whole_directory() {
    let entries: Vec<RawEntry> = (0..60_000)
        .map(|i| RawEntry::stored(&format!("f{i:05}.txt"), b""))
        .collect();
    let bytes = build(&entries, b"");
    let archive = read_directory(&bytes[..]).unwrap();
    let listing = Listing::build(&archive.entries).unwrap();
    let started = Instant::now();
    for offset in [0usize, 30_000, 59_990] {
        let page = listing.list(&archive.entries, "/", offset, 10).unwrap();
        assert_eq!(page["len"], 10);
        assert_eq!(page["entries"][0]["path"], format!("/f{offset:05}.txt"));
    }
    let deep = Instant::now();
    let total = (0..600)
        .map(|i| {
            listing.list(&archive.entries, "/", i * 100, 100).unwrap()["len"]
                .as_u64()
                .unwrap()
        })
        .sum::<u64>();
    eprintln!(
        "improvement 6: 60 000 entries, 3 positioned pages in {:?}, 600 pages in {:?} ({} entries)",
        started.elapsed(),
        deep.elapsed(),
        total
    );
    assert_eq!(total, 60_000);
    assert!(deep.elapsed() < Duration::from_secs(2));
}

fn open_archive(
    supervisor: &Supervisor,
    handle: &scode_service::supervisor::ServiceHandle,
) -> scode_service::ipc::Delivered {
    req(supervisor, handle, Op::Open, serde_json::json!({})).expect("reply")
}
