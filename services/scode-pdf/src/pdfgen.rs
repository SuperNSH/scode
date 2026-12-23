//! Generated test documents: Letter pages of a heading and paragraphs, a dense page of
//! translucent circles, and a page-tree chain. Pure string/byte assembly, used by the tests,
//! the bench and the fuzz target.

/// Heading topics, so no two pages' headings are the same line (a repeated one would read as a
/// running head and be dropped from the export).
pub const TOPICS: [&str; 8] = [
    "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel",
];

/// Page `page`'s (0-based) heading text.
pub fn heading(page: usize) -> String {
    format!("{} {}", page + 1, TOPICS[page % TOPICS.len()])
}

/// A PDF of `pages` Letter pages: page *n* carries its heading (Helvetica-Bold 20 pt, a seventh
/// of the way down: not a running head) and `paragraphs` lines of body text (Helvetica 11 pt),
/// each line unique so it can be found.
pub fn make_pdf(pages: usize, paragraphs: usize) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_vec(),
    ];
    let mut kids = Vec::new();
    for page in 0..pages {
        let mut content = format!("BT /F2 20 Tf 72 690 Td ({}) Tj ET\n", heading(page));
        for p in 0..paragraphs {
            let y = 660 - p as i32 * 16;
            content.push_str(&format!(
                "BT /F1 11 Tf 72 {y} Td (Page {} paragraph {} the quick brown fox jumps over the lazy dog.) Tj ET\n",
                page + 1,
                p + 1
            ));
        }
        let stream = content.into_bytes();
        let content_obj = format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            stream.len(),
            String::from_utf8_lossy(&stream)
        );
        objects.push(content_obj.into_bytes());
        let content_id = objects.len();
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        kids.push(objects.len());
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.iter()
            .map(|k| format!("{k} 0 R"))
            .collect::<Vec<_>>()
            .join(" "),
        pages
    )
    .into_bytes();
    assemble(&objects)
}

/// A PDF of raw `objects` (bodies, 1-based in order) with a classic xref table.
pub fn assemble(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n");
    let mut offsets = Vec::new();
    for (n, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", n + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in &offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// A page tree bomb: a chain of `count` `/Pages` nodes (each the only kid of the one before)
/// ending in one real page, written straight into one buffer (1 M nodes ≈ 60 MB).
pub struct PageTreeBomb {
    /// The PDF.
    pub bytes: Vec<u8>,
    /// Byte offset of each object's record (index = object number − 1).
    pub offsets: Vec<u32>,
    /// Objects in the file.
    pub objects: usize,
}

impl PageTreeBomb {
    /// Builds the bomb of `count` chained `/Pages` nodes.
    pub fn new(count: usize) -> Self {
        let objects = count + 3;
        let mut bytes = Vec::with_capacity(count * 64 + 4096);
        let mut offsets = Vec::with_capacity(objects);
        bytes.extend_from_slice(b"%PDF-1.4\n");
        let push = |bytes: &mut Vec<u8>, offsets: &mut Vec<u32>, body: String| {
            offsets.push(bytes.len() as u32);
            bytes.extend_from_slice(
                format!("{} 0 obj\n{}\nendobj\n", offsets.len(), body).as_bytes(),
            );
        };
        push(
            &mut bytes,
            &mut offsets,
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        );
        push(
            &mut bytes,
            &mut offsets,
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        );
        for n in 0..count {
            let parent = if n == 0 { 2 } else { n + 2 };
            push(
                &mut bytes,
                &mut offsets,
                format!(
                    "<< /Type /Pages /Parent {parent} 0 R /Kids [{} 0 R] /Count 1 >>",
                    n + 4
                ),
            );
        }
        push(&mut bytes, &mut offsets, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> /Contents 4 0 R >>".to_owned());
        let xref = bytes.len() as u32;
        bytes.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects + 1).as_bytes(),
        );
        for off in &offsets {
            bytes.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects + 1
            )
            .as_bytes(),
        );
        Self {
            bytes,
            offsets,
            objects,
        }
    }
}

/// A page of `paths` translucent filled circles (four cubics each): slow to interpret and
/// rasterise at a high scale, so a render is still running 100 ms in.
pub fn make_dense_pdf(paths: usize) -> Vec<u8> {
    const R: f64 = 8.0;
    const K: f64 = R * 0.5523;
    let mut content = String::with_capacity(paths * 96 + 64);
    content.push_str("q 0 0 0 rg 0.35 ca\n");
    for i in 0..paths {
        let cx = 16.0 + ((i % 90) as f64) * 6.4;
        let cy = 16.0 + ((i / 90 % 110) as f64) * 7.0;
        let p = |x: f64, y: f64| format!("{x:.1} {y:.1} ");
        let mut path = String::with_capacity(96);
        path.push_str(&p(cx - R, cy));
        path.push_str("m ");
        path.push_str(&p(cx - R, cy + K));
        path.push_str(&p(cx - K, cy + R));
        path.push_str(&p(cx, cy + R));
        path.push_str("c ");
        path.push_str(&p(cx + K, cy + R));
        path.push_str(&p(cx + R, cy + K));
        path.push_str(&p(cx + R, cy));
        path.push_str("c ");
        path.push_str(&p(cx + R, cy - K));
        path.push_str(&p(cx + K, cy - R));
        path.push_str(&p(cx, cy - R));
        path.push_str("c ");
        path.push_str(&p(cx - K, cy - R));
        path.push_str(&p(cx - R, cy - K));
        path.push_str(&p(cx - R, cy));
        path.push_str("c f\n");
        content.push_str(&path);
    }
    content.push_str("Q\n");
    let stream = content.into_bytes();
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> /Contents 4 0 R >>"
            .to_vec(),
        format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes(),
    ];
    objects[3].extend_from_slice(&stream);
    objects[3].extend_from_slice(b"\nendstream");
    assemble(&objects)
}
