//! W90 WS1: the kernel-level read bound of `scode_app::classify::classify_path`.
//! `/proc/self/io` `rchar` is a process-wide counter, so this lives in its
//! own test binary: sibling tests reading their fixtures would otherwise land
//! inside the measured window (observed 131 282 B = two heads in one window).

use scode_app::classify::{CLASSIFY_MAX_READ, ResourceKind, classify_path};
use std::path::PathBuf;

fn rchar() -> u64 {
    let io = std::fs::read_to_string("/proc/self/io").expect("/proc/self/io");
    io.lines()
        .find_map(|l| l.strip_prefix("rchar: "))
        .expect("rchar line")
        .trim()
        .parse()
        .expect("rchar u64")
}

fn tmp_base() -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("target/w90-tests"));
    std::fs::create_dir_all(&base).expect("create tmp base");
    base
}

#[test]
fn classify_path_reads_at_most_one_head_from_the_kernel() {
    let dir = tempfile::Builder::new()
        .prefix("w90-io-")
        .tempdir_in(tmp_base())
        .expect("tempdir under TMPDIR");
    let bin = dir.path().join("big.bin");
    let mut file = std::fs::File::create(&bin).expect("create sparse file");
    use std::io::Write;
    file.write_all(&[0x7f, b'E', b'L', b'F'])
        .expect("write head");
    file.set_len(400 << 20).expect("set_len");
    drop(file);

    let before = rchar();
    let resource = classify_path(&bin).expect("classify_path");
    let after = rchar();
    let delta = after.saturating_sub(before);

    assert_eq!(
        resource.kind,
        ResourceKind::UnknownBinary {
            bytes: 400 << 20,
            magic: [0x7f, b'E', b'L', b'F', 0, 0, 0, 0],
        }
    );
    assert!(
        resource.head_bytes_read <= CLASSIFY_MAX_READ,
        "{}",
        resource.head_bytes_read
    );
    assert!(
        delta <= CLASSIFY_MAX_READ as u64 + 4096,
        "rchar grew by {delta} bytes around one classify_path call"
    );
}
