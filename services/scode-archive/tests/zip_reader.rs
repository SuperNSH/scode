//! The ZIP reader on hand-built and `zip`-crate fixtures: round trips, names, comments,
//! data descriptors, EOCD placement, and every refusal (truncation, non-ZIP, ZIP64,
//! encryption, other methods, caps).

mod common;

use common::*;
use scode_archive::caps;
use scode_archive::listing::{Listing, canonical, is_safe};
use scode_archive::zip::{Budget, Cache, Entry, read_directory, read_entry};
use scode_proto::ErrorCode;

const TEXT: &[u8] = b"hello archive\n";

fn read_all(bytes: &[u8], name: &str) -> Vec<u8> {
    let archive = read_directory(bytes).unwrap();
    let entry = archive
        .entries
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("{name} in {:?}", archive.entries));
    let mut budget = Budget::default();
    read_entry(bytes, archive.len, entry, 0, u64::MAX / 2, &mut budget)
        .unwrap()
        .bytes
}

#[test]
fn store_and_deflate_round_trip() {
    let bytes = build(
        &[
            RawEntry::stored("a.txt", TEXT),
            RawEntry::deflated("dir/b.txt", &TEXT.repeat(100)),
        ],
        b"",
    );
    let archive = open(&bytes).unwrap();
    assert_eq!(archive.entries.len(), 2);
    assert_eq!(archive.entries[0].method, 0);
    assert_eq!(archive.entries[1].method, 8);
    assert_eq!(archive.entries[1].mtime, Some(1_641_038_400));
    assert_eq!(
        open(&build(
            &[RawEntry {
                dos: (0, 0),
                ..RawEntry::stored("x", b"")
            }],
            b""
        ))
        .unwrap()
        .entries[0]
            .mtime,
        None
    );
}

#[test]
fn zip_crate_archives_round_trip() {
    let payload: Vec<u8> = (0..200_000u32).map(|i| i.to_le_bytes()[0]).collect();
    let bytes = zip_bytes(
        &[
            ("stored.txt", false, b"plain"),
            ("big/bin.dat", false, &payload),
            ("empty-dir/", true, b""),
        ],
        b"",
    );
    let archive = open(&bytes).unwrap();
    assert_eq!(archive.entries.len(), 3);
    let names: Vec<&str> = archive.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["stored.txt", "big/bin.dat", "empty-dir"]);
    assert!(archive.entries[2].is_dir);
    assert_eq!(read_all(&bytes, "stored.txt"), b"plain");
    assert_eq!(read_all(&bytes, "big/bin.dat"), payload);
    let big = archive
        .entries
        .iter()
        .find(|e| e.name == "big/bin.dat")
        .unwrap();
    assert!(big.compressed < big.size);
}

#[test]
fn directory_entries_and_synthesised_folders() {
    let bytes = zip_bytes(
        &[("empty/", true, b""), ("deep/nested/file", false, b"x")],
        b"",
    );
    let archive = open(&bytes).unwrap();
    let listing = Listing::build(&archive.entries).unwrap();
    let root = listing.list(&archive.entries, "/", 0, 100).unwrap();
    assert_eq!(root["total"], 2);
    assert_eq!(root["entries"][0]["path"], "/deep");
    assert_eq!(root["entries"][0]["isDir"], true);
    assert_eq!(root["entries"][1]["path"], "/empty");
    assert_eq!(root["entries"][1]["isDir"], true);
    let deep = listing
        .list(&archive.entries, "/deep/nested", 0, 100)
        .unwrap();
    assert_eq!(deep["entries"][0]["path"], "/deep/nested/file");
    assert_eq!(deep["entries"][0]["isDir"], false);
    let tree = listing.tree("/").unwrap();
    assert_eq!(tree["nodes"], 3);
    assert_eq!(
        tree["directories"],
        serde_json::json!(["/deep", "/deep/nested", "/empty"])
    );
}

#[test]
fn archive_comment() {
    let bytes = zip_bytes(&[("a", false, b"a")], "kämmi \u{1F600}".as_bytes());
    let archive = open(&bytes).unwrap();
    assert_eq!(archive.comment.as_deref(), Some("kämmi \u{1F600}"));
    assert_eq!(
        open(&build(&[RawEntry::stored("a", b"")], b"note"))
            .unwrap()
            .comment
            .as_deref(),
        Some("note")
    );
    assert_eq!(
        open(&build(&[RawEntry::stored("a", b"")], b""))
            .unwrap()
            .comment,
        None
    );
}

#[test]
fn data_descriptor_entries() {
    let bytes = build(
        &[RawEntry {
            descriptor: true,
            ..RawEntry::deflated("streamed.txt", &TEXT.repeat(50))
        }],
        b"",
    );
    let archive = open(&bytes).unwrap();
    assert!(archive.entries[0].has_data_descriptor());
    assert_eq!(read_all(&bytes, "streamed.txt"), TEXT.repeat(50));
}

#[test]
fn utf8_and_cp437_names() {
    let bytes = zip_bytes(&[("ünïcode/文件.txt", false, "héllo".as_bytes())], b"");
    let archive = open(&bytes).unwrap();
    assert_eq!(archive.entries[0].name, "ünïcode/文件.txt");
    assert_eq!(read_all(&bytes, "ünïcode/文件.txt"), "héllo".as_bytes());
    let listing = Listing::build(&archive.entries).unwrap();
    let page = listing.list(&archive.entries, "/ünïcode", 0, 10).unwrap();
    assert_eq!(page["entries"][0]["path"], "/ünïcode/文件.txt");

    let mut cp = RawEntry::stored("", b"");
    cp.name = vec![0x82, 0x83, 0x84, b'.', b't', b'x', b't'];
    cp.flags = 0;
    let archive = open(&build(&[cp], b"")).unwrap();
    assert_eq!(archive.entries[0].name, "éâä.txt");

    let mut latin = RawEntry::stored("", b"");
    latin.name = vec![0xE9, b'.', b't', b'x', b't'];
    latin.flags = 0;
    let archive = open(&build(&[latin], b"")).unwrap();
    assert_eq!(archive.entries[0].name, "Θ.txt");
}

#[test]
fn eocd_found_up_to_66_kib_from_the_end() {
    let base = build(&[RawEntry::stored("a", b"a")], b"");
    for comment_len in [0usize, 1, 100, 65_535] {
        let mut bytes = base[..eocd_at(&base) + 22].to_vec();
        let comment = vec![b'x'; comment_len];
        bytes.truncate(bytes.len() - 2);
        bytes.extend_from_slice(&(comment_len as u16).to_le_bytes());
        bytes.extend_from_slice(&comment);
        let archive = open(&bytes).unwrap_or_else(|e| panic!("comment {comment_len}: {e:?}"));
        assert_eq!(archive.entries.len(), 1);
    }
    let mut trailing = base.clone();
    trailing.extend(std::iter::repeat_n(0xEE, 66 * 1024 + 1));
    let error = open(&trailing).expect_err("refused");
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.contains("signature"), "{error:?}");
    let mut just_inside = base.clone();
    just_inside.extend(std::iter::repeat_n(0xEE, 66 * 1024));
    assert_eq!(open(&just_inside).unwrap().entries.len(), 1);
}

#[test]
fn truncated_central_directory_is_parse() {
    let bytes = build(
        &[RawEntry::stored("a", b"a"), RawEntry::stored("b", b"b")],
        b"",
    );
    let eocd = eocd_at(&bytes);
    let cd_off = u32::from_le_bytes(bytes[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    let mut cut = bytes[..eocd - 6].to_vec();
    cut.extend_from_slice(&bytes[eocd..]);
    let error = open(&cut).expect_err("refused");
    assert_eq!(error.code, ErrorCode::Parse, "{error:?}");

    let mut lying = bytes.clone();
    lying[eocd + 10] = 3;
    let error = open(&lying).expect_err("refused");
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(
        error
            .detail
            .as_deref()
            .unwrap()
            .contains("3 entries, 2 parsed"),
        "{error:?}"
    );

    let mut bad_sig = bytes.clone();
    bad_sig[cd_off + 1] = 0;
    let error = open(&bad_sig).expect_err("refused");
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.contains("signature"), "{error:?}");

    let mut out_of_range = bytes.clone();
    out_of_range[eocd + 16..eocd + 20].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    assert_eq!(open(&out_of_range).err().unwrap().code, ErrorCode::Parse);
}

#[test]
fn non_zip_bytes_are_parse() {
    assert_eq!(open_code(b""), ErrorCode::Parse);
    assert_eq!(open_code(b"PK\x03\x04"), ErrorCode::Parse);
    assert_eq!(open_code(&[0u8; 21]), ErrorCode::Parse);
    assert_eq!(open_code(GARBAGE), ErrorCode::Parse);
    assert_eq!(
        open_code(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n"),
        ErrorCode::Parse
    );
}

const GARBAGE: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0, b'I', b'H', b'D', b'R', 0, 0, 0, 0,
];

#[test]
fn zip64_markers_are_unsupported() {
    let bytes = build(&[RawEntry::stored("a", b"a")], b"");
    let eocd = eocd_at(&bytes);
    for (at, value) in [
        (8usize, 0xFFFFu32),
        (10, 0xFFFF),
        (12, 0xFFFF_FFFF),
        (16, 0xFFFF_FFFF),
    ] {
        let mut patched = bytes.clone();
        let at = eocd + at;
        patched[at..at + 4].copy_from_slice(&value.to_le_bytes());
        let error = open(&patched).expect_err("refused");
        assert_eq!(
            error.code,
            ErrorCode::Unsupported,
            "patch at {at}: {error:?}"
        );
        assert!(error.message.contains("ZIP64"), "{error:?}");
    }
    let mut locator = bytes[..eocd].to_vec();
    locator.extend_from_slice(b"PK\x06\x07");
    locator.extend_from_slice(&[0u8; 16]);
    locator.extend_from_slice(&bytes[eocd..]);
    let error = open(&locator).err().unwrap();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.detail.as_deref().unwrap().contains("locator"),
        "{error:?}"
    );

    let mut extra = RawEntry::stored("a", b"a");
    extra.extra = 0x0001u16.to_le_bytes().to_vec();
    extra.extra.extend_from_slice(&16u16.to_le_bytes());
    extra.extra.extend_from_slice(&[0u8; 16]);
    let error = open(&build(&[extra], b"")).err().unwrap();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.detail.as_deref().unwrap().contains("extra"),
        "{error:?}"
    );

    let mut disk = bytes.clone();
    disk[eocd + 4] = 1;
    let error = open(&disk).err().unwrap();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("multi-disk"), "{error:?}");
}

#[test]
fn encrypted_and_other_methods_are_listed_but_not_read() {
    let bytes = build(&[RawEntry::stored("secret.txt", TEXT)], b"");
    let mut encrypted = bytes.clone();
    for at in [cd_offsets(&bytes)[0] + 8, lfh_offsets(&bytes)[0] + 6] {
        encrypted[at] |= 0x01;
    }
    let archive = open(&encrypted).unwrap();
    assert!(archive.entries[0].encrypted());
    let error = read_entry(
        &encrypted[..],
        archive.len,
        &archive.entries[0],
        0,
        10,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("encrypted"), "{error:?}");

    let mut bzip2 = bytes.clone();
    bzip2[cd_offsets(&bytes)[0] + 10..cd_offsets(&bytes)[0] + 12]
        .copy_from_slice(&12u16.to_le_bytes());
    bzip2[lfh_offsets(&bytes)[0] + 8..lfh_offsets(&bytes)[0] + 10]
        .copy_from_slice(&12u16.to_le_bytes());
    let archive = open(&bzip2).unwrap();
    assert!(!archive.entries[0].readable_method());
    let error = read_entry(
        &bzip2[..],
        archive.len,
        &archive.entries[0],
        0,
        10,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.detail.as_deref().unwrap().contains("method 12"),
        "{error:?}"
    );
}

#[test]
fn caps_are_typed_errors_with_numbers() {
    let bytes = build(&[RawEntry::stored("a", b"a")], b"");
    let error = read_directory(&Huge {
        inner: bytes.clone(),
        len: 17 << 30,
    })
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.detail.as_deref().unwrap().contains("17179869184"),
        "{error:?}"
    );

    let mut long = RawEntry::stored("", b"");
    long.name = vec![b'n'; 4097];
    let error = open(&build(&[long], b"")).err().unwrap();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.detail.as_deref().unwrap().contains("4097"),
        "{error:?}"
    );

    let mut ok = RawEntry::stored("", b"");
    ok.name = vec![b'n'; 4096];
    assert_eq!(open(&build(&[ok], b"")).unwrap().entries.len(), 1);

    let mut huge = RawEntry::stored("big", b"x");
    huge.size = 256 << 20 | 1;
    let built = build(&[huge], b"");
    let archive = open(&built).unwrap();
    let error = read_entry(
        &built[..],
        archive.len,
        &archive.entries[0],
        0,
        1,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.detail.as_deref().unwrap().contains("268435457"),
        "{error:?}"
    );

    let mut lie = RawEntry::deflated("a", TEXT);
    lie.crc ^= 0xFFFF;
    let built = build(&[lie], b"");
    let archive = open(&built).unwrap();
    let error = read_entry(
        &built[..],
        archive.len,
        &archive.entries[0],
        0,
        100,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.contains("CRC"), "{error:?}");

    let mut short = RawEntry::stored("a", TEXT);
    short.size = 4;
    let built = build(&[short], b"");
    let archive = open(&built).unwrap();
    let error = read_entry(
        &built[..],
        archive.len,
        &archive.entries[0],
        0,
        100,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.contains("size"), "{error:?}");
}

struct Huge {
    inner: Vec<u8>,
    len: u64,
}

impl scode_archive::zip::ReadAt for Huge {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
        self.inner[..].read_exact_at(buf, offset)
    }
}

#[test]
fn entries_beyond_the_cap_are_refused() {
    let entries: Vec<RawEntry> = (0..150_000)
        .map(|i| RawEntry::stored(&format!("f{i}"), b""))
        .collect();
    let bytes = build(&entries, b"");
    let eocd = eocd_at(&bytes);
    assert_ne!(
        (
            eocd + 8,
            u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]])
        ),
        (0, 0xFFFF)
    );
    let started = std::time::Instant::now();
    let error = open(&bytes).expect_err("refused");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.detail.as_deref().unwrap().contains("100001"),
        "{error:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn partial_reads_and_eof() {
    let bytes = build(&[RawEntry::deflated("d", &TEXT.repeat(1000))], b"");
    let archive = open(&bytes).unwrap();
    let entry = &archive.entries[0];
    let full = TEXT.repeat(1000);
    let mid = read_entry(
        &bytes[..],
        archive.len,
        entry,
        100,
        50,
        &mut Budget::default(),
    )
    .unwrap();
    assert_eq!(mid.bytes, full[100..150]);
    assert!(!mid.eof);
    let tail = read_entry(
        &bytes[..],
        archive.len,
        entry,
        full.len() as u64 - 5,
        50,
        &mut Budget::default(),
    )
    .unwrap();
    assert_eq!(tail.bytes, full[full.len() - 5..]);
    assert!(tail.eof);
    let past = read_entry(
        &bytes[..],
        archive.len,
        entry,
        full.len() as u64 + 10,
        50,
        &mut Budget::default(),
    )
    .unwrap();
    assert!(past.bytes.is_empty());
    assert!(past.eof);
    let mut budget = Budget::default();
    let whole = read_entry(&bytes[..], archive.len, entry, 0, 1 << 20, &mut budget).unwrap();
    assert_eq!(whole.bytes.len(), full.len());
    assert!(whole.eof);
    assert_eq!(budget.produced, full.len() as u64);
}

#[test]
fn a_zip_bomb_reads_only_what_is_asked_for() {
    let zeros = vec![0u8; 8 << 20];
    let bomb = RawEntry::deflated("bomb", &zeros);
    let ratio = bomb.size as f64 / bomb.compressed.len() as f64;
    assert!(ratio > 1000.0, "fixture ratio {ratio}");
    let bytes = build(&[bomb], b"");
    let archive = open(&bytes).unwrap();
    let mut budget = Budget::default();
    let read = read_entry(
        &bytes[..],
        archive.len,
        &archive.entries[0],
        0,
        64 * 1024,
        &mut budget,
    )
    .unwrap();
    assert_eq!(read.bytes.len(), 64 * 1024);
    assert_eq!(budget.produced, 64 * 1024);
    assert!(!read.eof);

    let honest = RawEntry::deflated("ok", &vec![0u8; 256 * 1024]);
    let bytes = build(&[honest], b"");
    let archive = open(&bytes).unwrap();
    let mut budget = Budget::default();
    read_entry(
        &bytes[..],
        archive.len,
        &archive.entries[0],
        0,
        1 << 20,
        &mut budget,
    )
    .unwrap();
}

#[test]
fn local_header_must_agree_with_central_directory() {
    let bytes = build(&[RawEntry::stored("a", TEXT)], b"");
    let archive = open(&bytes).unwrap();
    let mut bad = bytes.clone();
    bad[lfh_offsets(&bytes)[0]] = 0;
    let error = read_entry(
        &bad[..],
        archive.len,
        &archive.entries[0],
        0,
        10,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.contains("local"), "{error:?}");

    let mut renamed = bytes.clone();
    let at = lfh_offsets(&bytes)[0] + 30;
    renamed[at] = b'b';
    let error = read_entry(
        &renamed[..],
        archive.len,
        &archive.entries[0],
        0,
        10,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert!(error.message.contains("name"), "{error:?}");

    let mut off = bytes.clone();
    let cd = cd_offsets(&bytes)[0];
    off[cd + 42..cd + 46].copy_from_slice(&(bytes.len() as u32 - 4).to_le_bytes());
    let archive = open(&off).unwrap();
    let error = read_entry(
        &off[..],
        archive.len,
        &archive.entries[0],
        0,
        10,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Parse);

    let mut running = bytes.clone();
    let cd = cd_offsets(&bytes)[0];
    running[cd + 20..cd + 24].copy_from_slice(&1_000u32.to_le_bytes());
    let archive = open(&running).unwrap();
    let error = read_entry(
        &running[..],
        archive.len,
        &archive.entries[0],
        0,
        10,
        &mut Budget::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Parse);
    assert!(error.message.contains("past the end"), "{error:?}");
}

#[test]
fn zip_slip_names_are_listed_but_refused() {
    let entries = vec![
        RawEntry::stored("../x", b"up"),
        RawEntry::stored("/etc/passwd", b"root"),
        RawEntry::stored("C:\\x", b"drive"),
        RawEntry::stored("ok/../../x", b"up"),
        RawEntry::stored("ok/file", b"fine"),
    ];
    let bytes = build(&entries, b"");
    let archive = open(&bytes).unwrap();
    let listing = Listing::build(&archive.entries).unwrap();
    assert!(!is_safe("../x"));
    assert!(!is_safe("/etc/passwd"));
    assert!(!is_safe("C:\\x"));
    assert!(!is_safe("ok/../../x"));
    assert!(is_safe("ok/file"));
    assert!(is_safe("a..b/c.."));
    assert_eq!(canonical("/a//b/./c/"), "a/b/c");
    for name in ["../x", "/etc/passwd", "C:\\x", "ok/../../x"] {
        let error = listing
            .read(
                &bytes[..],
                &archive,
                name,
                0,
                10,
                &mut Budget::default(),
                &mut Cache::default(),
            )
            .err()
            .unwrap();
        assert_eq!(error.code, ErrorCode::Permission, "{name}: {error:?}");
    }
    let (_, read) = listing
        .read(
            &bytes[..],
            &archive,
            "/ok/file",
            0,
            10,
            &mut Budget::default(),
            &mut Cache::default(),
        )
        .unwrap();
    assert_eq!(read.bytes, b"fine");
    let root = listing.list(&archive.entries, "/", 0, 100).unwrap();
    let paths: Vec<&str> = root["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["/..", "/C:", "/etc", "/ok"]);
    let etc = listing.list(&archive.entries, "/etc", 0, 10).unwrap();
    assert_eq!(etc["entries"][0]["path"], "/etc/passwd");
    assert_eq!(etc["entries"][0]["isDir"], false);
    let error = listing
        .read(
            &bytes[..],
            &archive,
            "/..",
            0,
            10,
            &mut Budget::default(),
            &mut Cache::default(),
        )
        .err()
        .unwrap();
    assert!(error.message.contains("directory"), "{error:?}");
    let error = listing
        .read(
            &bytes[..],
            &archive,
            "/missing",
            0,
            10,
            &mut Budget::default(),
            &mut Cache::default(),
        )
        .err()
        .unwrap();
    assert!(error.message.contains("no such"), "{error:?}");
    let error = listing
        .list(&archive.entries, "/nope", 0, 10)
        .err()
        .unwrap();
    assert!(error.message.contains("no such"), "{error:?}");
}

#[test]
fn list_pages_are_sorted_bounded_and_paged() {
    let mut entries: Vec<RawEntry> = (0..2000)
        .map(|i| RawEntry::stored(&format!("f{i}.txt"), b""))
        .collect();
    entries.extend((0..7).map(|i| RawEntry::stored(&format!("d{i}/"), b"")));
    let bytes = build(&entries, b"");
    let archive = open(&bytes).unwrap();
    let listing = Listing::build(&archive.entries).unwrap();
    let first = listing.list(&archive.entries, "/", 0, 500).unwrap();
    assert_eq!(first["total"], 2007);
    assert_eq!(first["len"], 500);
    assert_eq!(first["eof"], false);
    let paths: Vec<&str> = first["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        &paths[..7],
        ["/d0", "/d1", "/d2", "/d3", "/d4", "/d5", "/d6"]
    );
    assert_eq!(paths[7], "/f0.txt");
    let second = listing.list(&archive.entries, "/", 500, 5000).unwrap();
    assert_eq!(second["len"], 1507);
    assert_eq!(second["eof"], true);
    assert!(
        second.to_string().len() < caps::REPLY_BUDGET,
        "{}",
        second.to_string().len()
    );
    let last = listing.list(&archive.entries, "/", 2006, 5000).unwrap();
    assert_eq!(last["len"], 1);
    assert_eq!(last["eof"], true);
    let beyond = listing.list(&archive.entries, "/", 5000, 500).unwrap();
    assert_eq!(beyond["len"], 0);
    assert_eq!(beyond["eof"], true);
    let empty = listing.list(&archive.entries, "/", 0, 0).unwrap();
    assert_eq!(empty["len"], 0);

    let many_dirs: Vec<RawEntry> = (0..5000)
        .map(|i| RawEntry::stored(&format!("dir{i}/"), b""))
        .collect();
    let archive = open(&build(&many_dirs, b"")).unwrap();
    let listing = Listing::build(&archive.entries).unwrap();
    let tree = listing.tree("/").unwrap();
    assert_eq!(tree["truncated"], false);
    assert!(tree.to_string().len() < caps::REPLY_BUDGET);
    assert_eq!(tree["nodes"], 5000);
    let directories = tree["directories"].as_array().unwrap();
    assert_eq!(directories.len(), 5000);
    assert_eq!(directories[1], "/dir1");
    assert_eq!(directories[4999], "/dir999");
}

#[test]
fn entry_struct_fields_round_trip_through_listing() {
    let bytes = build(&[RawEntry::deflated("z", &TEXT.repeat(10))], b"");
    let archive = open(&bytes).unwrap();
    let entry: &Entry = &archive.entries[0];
    let listing = Listing::build(&archive.entries).unwrap();
    let page = listing.list(&archive.entries, "/", 0, 10).unwrap();
    assert_eq!(page["entries"][0]["size"], entry.size);
    assert_eq!(page["entries"][0]["compressed"], entry.compressed);
    assert_eq!(page["entries"][0]["method"], 8);
    assert_eq!(page["entries"][0]["crc32"], entry.crc32);
    assert!(page["entries"][0]["mtime"].is_i64());
}
