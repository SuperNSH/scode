//! `scode-archive` hot paths (divan): central-directory parse + listing build, one `list`
//! page of 500, one 64 KiB `read` of a deflated entry. Run: `cargo bench` (release, p50/p95
//! are divan's median / 95th percentile).

use divan::Bencher;
use scode_archive::listing::Listing;
use scode_archive::zip::{Budget, read_directory, read_entry};

fn main() {
    divan::main();
}

fn zip_bytes(entries: usize, data: &[u8]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer
        .add_directory("src", zip::write::SimpleFileOptions::default())
        .unwrap();
    let mut seen = std::collections::HashSet::new();
    for i in 0..entries {
        let dir = format!("src/sub{}", i % 1200);
        if seen.insert(dir.clone()) {
            writer
                .add_directory(&dir, zip::write::SimpleFileOptions::default())
                .unwrap();
        }
        writer
            .start_file(format!("{dir}/file{i}.txt"), options)
            .unwrap();
        std::io::Write::write_all(&mut writer, data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn archive_10k() -> Vec<u8> {
    zip_bytes(10_000, b"line\n")
}

#[divan::bench]
fn open_10k_entries(bencher: Bencher) {
    let bytes = archive_10k();
    bencher.bench(|| {
        let archive = read_directory(&bytes[..]).unwrap();
        assert_eq!(archive.entries.len(), 11_201);
        let listing = Listing::build(&archive.entries).unwrap();
        assert_eq!(listing.len(), 11_201);
    });
}

#[divan::bench]
fn list_page_500(bencher: Bencher) {
    let bytes = archive_10k();
    let archive = read_directory(&bytes[..]).unwrap();
    let listing = Listing::build(&archive.entries).unwrap();
    bencher.bench(|| {
        let page = listing.list(&archive.entries, "/src", 0, 500).unwrap();
        assert_eq!(page["len"], 500);
    });
}

#[divan::bench]
fn list_page_500_at_offset_5000(bencher: Bencher) {
    let bytes = archive_10k();
    let archive = read_directory(&bytes[..]).unwrap();
    let listing = Listing::build(&archive.entries).unwrap();
    bencher.bench(|| {
        let page = listing.list(&archive.entries, "/src", 5000, 500).unwrap();
        assert_eq!(page["offset"], 5000);
    });
}

#[divan::bench]
fn read_64k_deflated(bencher: Bencher) {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let payload: Vec<u8> = (0..1u32 << 20)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect();
    let bytes = zip_bytes(1, &payload);
    let archive = read_directory(&bytes[..]).unwrap();
    let entry = archive.entries.iter().find(|e| !e.is_dir).unwrap().clone();
    assert!(
        entry.compressed as f64 / entry.size as f64 > 0.5,
        "fixture must not compress"
    );
    bencher.bench(|| {
        let mut budget = Budget::default();
        let read = read_entry(&bytes[..], archive.len, &entry, 0, 64 * 1024, &mut budget).unwrap();
        assert_eq!(read.bytes.len(), 64 * 1024);
    });
}
