//! L-5 (security audit): a file cut short while it's open (another program truncating
//! it, a network share going away) gives an error or the old bytes, never a crash. Run in a
//! child process, since a crash would take the test runner with it.

#[cfg(unix)]
use reader_core::Document;
#[cfg(unix)]
use std::path::PathBuf;

/// One page of text, `lines` lines of it, stored uncompressed.
#[cfg(unix)]
fn pdf(lines: usize) -> Vec<u8> {
    let content = "BT /F1 12 Tf 72 720 Td (A line of text on the page.) Tj ET\n".repeat(lines);
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n\r\n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[cfg(unix)]
#[test]
fn a_file_truncated_underneath_doesnt_crash() {
    if let Some(path) = std::env::var_os("READER_TRUNCATE_CHILD") {
        let path = PathBuf::from(path);
        let doc = Document::open(&path).unwrap();
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(0).unwrap();
        let _ = doc.text_page(0);
        return;
    }
    let dir = std::env::temp_dir().join(format!("reader-truncated-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("doc.pdf");
    std::fs::write(&path, pdf(4000)).unwrap();
    let name = match module_path!().split_once("::") {
        Some((_, m)) => format!("{m}::a_file_truncated_underneath_doesnt_crash"),
        None => "a_file_truncated_underneath_doesnt_crash".into(),
    };
    let out = std::process::Command::new(std::env::current_exe().unwrap()).args([name.as_str(), "--exact", "--test-threads=1"]).env("READER_TRUNCATE_CHILD", &path).output().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert!(out.status.success(), "the child crashed: {:?} (signal {:?})", out.status, out.status.signal());
    let _ = std::fs::remove_dir_all(&dir);
}
