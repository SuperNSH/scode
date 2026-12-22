use scode_doc::{DocCoords, apply_edits_to_rope, apply_edits_to_string};
use scode_lsp::positions::PositionEncoding;
use scode_lsp::sync::{DocumentSync, SyncConfig, SyncKind};
use scode_proto::{
    ChangeOrigin, DocDelta, DocId, EditList, LineCol, LineColByte, Revision, ScodeResult,
    TextEdit,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Instant;

struct Oracle {
    starts: Vec<usize>,
    byte_u16: Vec<Option<u32>>,
    u16_byte: Vec<Option<usize>>,
    exotic: usize,
    total_u16: u32,
}

impl Oracle {
    fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut starts = vec![0usize];
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'\r' {
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 2;
                } else {
                    i += 1;
                }
                starts.push(i);
            } else if bytes[i] == b'\n' {
                i += 1;
                starts.push(i);
            } else {
                i += 1;
            }
        }
        let mut byte_u16: Vec<Option<u32>> = vec![None; text.len() + 1];
        let mut units_vec: Vec<Option<usize>> = Vec::new();
        let mut units = 0u32;
        for (idx, ch) in text.char_indices() {
            byte_u16[idx] = Some(units);
            units_vec.push(Some(idx));
            for _ in 1..ch.len_utf16() {
                units_vec.push(None);
            }
            units += ch.len_utf16() as u32;
        }
        byte_u16[text.len()] = Some(units);
        units_vec.push(Some(text.len()));
        let exotic = text
            .chars()
            .filter(|&ch| matches!(ch, '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'))
            .count();
        Self {
            starts,
            byte_u16,
            u16_byte: units_vec,
            exotic,
            total_u16: units,
        }
    }

    fn byte_to_u16(&self, byte: usize) -> Option<usize> {
        self.byte_u16.get(byte).copied().flatten().map(|v| v as usize)
    }

    fn utf16_to_byte(&self, unit: usize) -> Option<usize> {
        self.u16_byte.get(unit).copied().flatten()
    }

    fn line_of(&self, byte: usize) -> usize {
        self.starts.partition_point(|&s| s <= byte) - 1
    }

    fn byte_to_line_col(&self, byte: usize) -> Option<LineCol> {
        let units = self.byte_to_u16(byte)?;
        let line = self.line_of(byte);
        let start_units = self.byte_to_u16(self.starts[line])?;
        Some(LineCol::new(
            line as u32,
            (units - start_units) as u32,
        ))
    }

    fn byte_to_line_col_byte(&self, byte: usize) -> Option<LineColByte> {
        self.byte_to_u16(byte)?;
        let line = self.line_of(byte);
        Some(LineColByte::new(
            line as u32,
            (byte - self.starts[line]) as u32,
        ))
    }

    fn line_bound(&self, line: usize) -> usize {
        self.starts
            .get(line + 1)
            .copied()
            .unwrap_or_else(|| self.byte_u16.len() - 1)
    }

    fn line_u16_len(&self, line: usize) -> usize {
        let start = self.byte_to_u16(self.starts[line]).unwrap_or(0);
        let bound = self.byte_to_u16(self.line_bound(line)).unwrap_or(0);
        bound - start
    }

    fn line_col_to_byte(&self, line: u32, col: u32) -> Option<usize> {
        let line = line as usize;
        let start = *self.starts.get(line)?;
        let bound = self.line_bound(line);
        if col as usize > self.line_u16_len(line) {
            return None;
        }
        let target = self.byte_to_u16(start)? + col as usize;
        let byte = self.utf16_to_byte(target)?;
        if byte > bound {
            return None;
        }
        Some(byte)
    }

    fn line_col_to_u16(&self, line: u32, col: u32) -> Option<usize> {
        self.byte_to_u16(self.line_col_to_byte(line, col)?)
    }

    fn line_col_byte_to_byte(&self, line: u32, col_byte: u32) -> Option<usize> {
        let line = line as usize;
        let start = *self.starts.get(line)?;
        let bound = self.line_bound(line);
        let byte = start + col_byte as usize;
        if byte > bound {
            return None;
        }
        self.byte_to_u16(byte)?;
        Some(byte)
    }
}

fn note(examples: &mut Vec<String>, msg: String) {
    if examples.len() < 14 {
        examples.push(msg);
    }
}

fn eq<T: PartialEq + std::fmt::Debug>(
    got: ScodeResult<T>,
    want: Option<T>,
    name: &str,
    text: &str,
    examples: &mut Vec<String>,
) -> usize {
    match (got, want) {
        (Ok(g), Some(w)) if g == w => 0,
        (Err(_), None) => 0,
        (g, w) => {
            note(
                examples,
                format!("{name} text={text:?} got={g:?} want={w:?}"),
            );
            1
        }
    }
}

fn print_examples(tag: &str, examples: &[String]) {
    for ex in examples.iter().take(6) {
        println!("{tag} example {ex}");
    }
}

fn compare_all(coords: &DocCoords, text: &str, examples: &mut Vec<String>) -> usize {
    let oracle = Oracle::new(text);
    let mut mismatches = 0usize;
    if coords.len_lines() != oracle.starts.len() {
        mismatches += 1;
        note(examples, format!("len_lines text={text:?} got={} want={}", coords.len_lines(), oracle.starts.len()));
    }
    if coords.len_utf16() != oracle.total_u16 {
        mismatches += 1;
        note(examples, format!("len_utf16 text={text:?} got={} want={}", coords.len_utf16(), oracle.total_u16));
    }
    if coords.exotic_breaks() != oracle.exotic {
        mismatches += 1;
        note(examples, format!("exotic text={text:?} got={} want={}", coords.exotic_breaks(), oracle.exotic));
    }
    let want_starts: Vec<u32> = oracle.starts.iter().map(|&v| v as u32).collect();
    if coords.line_starts() != want_starts.as_slice() {
        mismatches += 1;
        note(examples, format!("line_starts text={text:?} got={:?} want={want_starts:?}", coords.line_starts()));
    }
    if coords.rope().to_string() != text {
        mismatches += 1;
        note(examples, format!("rope text mismatch got={:?} want={text:?}", coords.rope().to_string()));
    }
    if coords.is_ascii() != text.is_ascii() {
        mismatches += 1;
        note(examples, format!("is_ascii text={text:?}"));
    }
    for byte in 0..=(text.len() as u32).saturating_add(1) {
        let b = byte as usize;
        mismatches += eq(
            coords.byte_to_utf16(byte),
            oracle.byte_to_u16(b).map(|v| v as u32),
            "byte_to_utf16",
            text,
            examples,
        );
        mismatches += eq(
            coords.byte_to_line_col(byte),
            oracle.byte_to_line_col(b),
            "byte_to_line_col",
            text,
            examples,
        );
        mismatches += eq(
            coords.byte_to_line_col_byte(byte),
            oracle.byte_to_line_col_byte(b),
            "byte_to_line_col_byte",
            text,
            examples,
        );
    }
    for unit in 0..=oracle.total_u16.saturating_add(1) {
        let u = unit as usize;
        mismatches += eq(
            coords.utf16_to_byte(unit),
            oracle.utf16_to_byte(u).map(|v| v as u32),
            "utf16_to_byte",
            text,
            examples,
        );
        mismatches += eq(
            coords.utf16_to_line_col(unit),
            oracle.byte_to_line_col(oracle.utf16_to_byte(u).unwrap_or(usize::MAX)).filter(|_| oracle.utf16_to_byte(u).is_some()),
            "utf16_to_line_col",
            text,
            examples,
        );
        mismatches += eq(
            coords.line_col_to_utf16(LineCol::new(0, unit)),
            oracle.line_col_to_u16(0, unit).map(|v| v as u32),
            "line_col_to_utf16_line0",
            text,
            examples,
        );
    }
    let mut line_cols: Vec<LineCol> = Vec::new();
    for line in 0..=(oracle.starts.len() as u32).saturating_add(1) {
        let llen = if (line as usize) < oracle.starts.len() {
            oracle.line_u16_len(line as usize) as u32
        } else {
            0
        };
        for col in 0..=(llen + 2) {
            let pos = LineCol::new(line, col);
            line_cols.push(pos);
            mismatches += eq(
                coords.line_col_to_byte(pos),
                oracle.line_col_to_byte(line, col).map(|v| v as u32),
                "line_col_to_byte",
                text,
                examples,
            );
            mismatches += eq(
                coords.line_col_to_utf16(pos),
                oracle.line_col_to_u16(line, col).map(|v| v as u32),
                "line_col_to_utf16",
                text,
                examples,
            );
        }
        let start = oracle.starts.get(line as usize).copied().unwrap_or(text.len());
        let bound = oracle.line_bound(line as usize);
        for col_byte in 0..=((bound - start) as u32 + 2) {
            mismatches += eq(
                coords.line_col_byte_to_byte(LineColByte::new(line, col_byte)),
                oracle.line_col_byte_to_byte(line, col_byte).map(|v| v as u32),
                "line_col_byte_to_byte",
                text,
                examples,
            );
        }
    }
    mismatches += eq(
        coords.byte_to_line_col(u32::MAX),
        None,
        "byte_to_line_col_max",
        text,
        examples,
    );
    mismatches += eq(coords.utf16_to_byte(u32::MAX), None, "utf16_to_byte_max", text, examples);
    let all_bytes: Vec<u32> = (0..=(text.len() as u32)).collect();
    let all_units: Vec<u32> = (0..=oracle.total_u16).collect();
    let mut out_lc: Vec<LineCol> = Vec::new();
    let batch_res = coords.batch_byte_to_line_col(&all_bytes, &mut out_lc);
    let mut want_lc: Vec<LineCol> = Vec::new();
    let mut want_err = false;
    for &b in &all_bytes {
        match oracle.byte_to_line_col(b as usize) {
            Some(v) => want_lc.push(v),
            None => {
                want_err = true;
                break;
            }
        }
    }
    if out_lc != want_lc || batch_res.is_err() != want_err {
        mismatches += 1;
        note(examples, format!("batch_byte_to_line_col text={text:?} got_err={} want_err={want_err} got_len={} want_len={}", batch_res.is_err(), out_lc.len(), want_lc.len()));
    }
    let mut out_u32: Vec<u32> = Vec::new();
    let batch_res = coords.batch_line_col_to_byte(&line_cols, &mut out_u32);
    let mut want_u32: Vec<u32> = Vec::new();
    let mut want_err = false;
    for pos in &line_cols {
        match oracle.line_col_to_byte(pos.line, pos.column_utf16) {
            Some(v) => want_u32.push(v as u32),
            None => {
                want_err = true;
                break;
            }
        }
    }
    if out_u32 != want_u32 || batch_res.is_err() != want_err {
        mismatches += 1;
        note(examples, format!("batch_line_col_to_byte text={text:?} got_err={} want_err={want_err} got_len={} want_len={}", batch_res.is_err(), out_u32.len(), want_u32.len()));
    }
    let mut out_u32: Vec<u32> = Vec::new();
    let batch_res = coords.batch_byte_to_utf16(&all_bytes, &mut out_u32);
    let mut want_u32: Vec<u32> = Vec::new();
    let mut want_err = false;
    for &b in &all_bytes {
        match oracle.byte_to_u16(b as usize) {
            Some(v) => want_u32.push(v as u32),
            None => {
                want_err = true;
                break;
            }
        }
    }
    if out_u32 != want_u32 || batch_res.is_err() != want_err {
        mismatches += 1;
        note(examples, format!("batch_byte_to_utf16 text={text:?} got_err={} want_err={want_err} got_len={} want_len={}", batch_res.is_err(), out_u32.len(), want_u32.len()));
    }
    let mut out_u32: Vec<u32> = Vec::new();
    let batch_res = coords.batch_utf16_to_byte(&all_units, &mut out_u32);
    let mut want_u32: Vec<u32> = Vec::new();
    let mut want_err = false;
    for &u in &all_units {
        match oracle.utf16_to_byte(u as usize) {
            Some(v) => want_u32.push(v as u32),
            None => {
                want_err = true;
                break;
            }
        }
    }
    if out_u32 != want_u32 || batch_res.is_err() != want_err {
        mismatches += 1;
        note(examples, format!("batch_utf16_to_byte text={text:?} got_err={} want_err={want_err} got_len={} want_len={}", batch_res.is_err(), out_u32.len(), want_u32.len()));
    }
    mismatches
}

fn boundaries(text: &str) -> Vec<u32> {
    let mut out = vec![0u32];
    let mut acc = 0u32;
    for ch in text.chars() {
        acc += ch.len_utf16() as u32;
        out.push(acc);
    }
    out
}

fn apply_single(base: &DocCoords, edit: &TextEdit) -> DocCoords {
    let mut rope = base.rope().clone();
    apply_edits_to_rope(&mut rope, std::slice::from_ref(edit)).unwrap();
    base.apply_edit(rope, std::slice::from_ref(edit))
}

fn section_a() {
    let mut examples: Vec<String> = Vec::new();
    let text = "alpha\nbbbbb\nccccc\nddddd\neeeee\n";
    let c0 = DocCoords::new(text);
    let warm = compare_all(&c0, text, &mut examples);
    let retained = c0.clone();
    let new_text = "xalpha\nbbbbb\nccccc\nddddd\neeeee\n";
    let c1 = apply_single(&c0, &TextEdit::insert(0, "x"));
    let new_mm = compare_all(&c1, new_text, &mut examples);
    let old_after = compare_all(&retained, text, &mut examples);
    let old_after_c0 = compare_all(&c0, text, &mut examples);
    let specific_retained = retained.line_col_to_byte(LineCol::new(2, 2));
    let specific_new = c1.line_col_to_byte(LineCol::new(2, 2));
    println!(
        "A snapshot_isolation warm_mm={warm} new_mm={new_mm} retained_old_mm={old_after} c0_after_mm={old_after_c0} retained_line2col2={specific_retained:?} want=Ok(14) new_line2col2={specific_new:?} want_new=Ok(15)"
    );
    print_examples("A", &examples);
}

fn make_delta(doc: DocId, from: u64, edits: Vec<TextEdit>, full_len: u32) -> DocDelta {
    let mut list = EditList::new();
    list.extend(edits);
    DocDelta::new(
        doc,
        Revision::new(from),
        Revision::new(from + 1),
        ChangeOrigin::UserTyping,
        list,
        full_len,
    )
}

fn section_b() {
    let mut examples: Vec<String> = Vec::new();
    let text = "alpha\nbbbbb\nccccc\nddddd\neeeee\n";
    let sync = DocumentSync::new(SyncConfig::default());
    let doc = DocId::new(910_501);
    sync.did_open(doc, "file:///w49.rs", "rust", text).unwrap();
    let installed = sync.coords(doc).unwrap();
    let warm = compare_all(&installed, text, &mut examples);
    let retained = sync.coords(doc).unwrap();
    let len16 = installed.len_utf16();
    let bad = make_delta(doc, 0, vec![TextEdit::insert(0, "y")], len16 + 999);
    let bad_res = sync.did_change(&bad);
    let after = sync.coords(doc).unwrap();
    let after_mm = compare_all(&after, text, &mut examples);
    let retained_mm = compare_all(&retained, text, &mut examples);
    let specific_after = after.line_col_to_byte(LineCol::new(2, 2));
    let specific_retained = retained.line_col_to_byte(LineCol::new(2, 2));
    println!(
        "B failed_did_change warm_mm={warm} bad_is_err={} bad_code={:?} after_mm={after_mm} retained_mm={retained_mm} after_line2col2={specific_after:?} retained_line2col2={specific_retained:?} want=Ok(14)",
        bad_res.is_err(),
        bad_res.as_ref().err().map(|e| e.code.as_str().to_string())
    );
    let doc2 = DocId::new(910_502);
    sync.did_open(doc2, "file:///w49b.rs", "rust", text).unwrap();
    let warm2 = compare_all(&sync.coords(doc2).unwrap(), text, &mut examples);
    let retained2 = sync.coords(doc2).unwrap();
    let good = make_delta(doc2, 0, vec![TextEdit::insert(0, "x")], len16 + 1);
    let good_res = sync.did_change(&good);
    let new_text = "xalpha\nbbbbb\nccccc\nddddd\neeeee\n";
    let installed2 = sync.coords(doc2).unwrap();
    let new_mm = compare_all(&installed2, new_text, &mut examples);
    let retained2_mm = compare_all(&retained2, text, &mut examples);
    let retained2_specific = retained2.line_col_to_byte(LineCol::new(2, 2));
    let snapshot_ok = sync.text_snapshot(doc2).as_deref() == Some(new_text);
    println!(
        "B2 successful_did_change warm_mm={warm2} good_is_ok={} new_mm={new_mm} retained_old_mm={retained2_mm} retained_line2col2={retained2_specific:?} want=Ok(14) snapshot_ok={snapshot_ok}",
        good_res.is_ok()
    );
    print_examples("B", &examples);
}

fn section_c() {
    let mut examples: Vec<String> = Vec::new();
    let corpus: Vec<&str> = vec![
        "",
        "a",
        "\n\n",
        "a\r\nb\rc\n",
        "trailing\r\n",
        "trailing\r",
        "a\u{4e2d}\u{1f980}\u{e9}x\r\ny\rz\n",
        "\u{2028}\u{b}\u{c}\u{85}\u{2029}plain\n",
        "x\ny\r\nz\r",
        "\r\n\r\n",
        "no breaks \u{4e2d}\u{1f980}",
        "\r\na\rb\n\nc",
    ];
    let replacements: Vec<&str> = vec!["\n", "\r", "\r\n", "", "x", "\r\n\r", "\n\n", "\u{2028}", "\u{e9}\u{1f980}"];
    let mut cases = 0usize;
    let mut warm_mm = 0usize;
    let mut new_mm = 0usize;
    let mut retained_mm = 0usize;
    let mut retained_cases = 0usize;
    for text in &corpus {
        let bounds = boundaries(text);
        let oracle = Oracle::new(text);
        for (i, &lo) in bounds.iter().enumerate() {
            for &hi in bounds.iter().skip(i) {
                for repl in &replacements {
                    cases += 1;
                    let c0 = DocCoords::new(text);
                    warm_mm += compare_all(&c0, text, &mut examples);
                    let retained = c0.clone();
                    let edit = TextEdit::replace(lo, hi, *repl).unwrap();
                    let new_text = apply_edits_to_string(text, std::slice::from_ref(&edit)).unwrap();
                    let c1 = apply_single(&c0, &edit);
                    new_mm += compare_all(&c1, &new_text, &mut examples);
                    let rmm = compare_all(&retained, text, &mut examples);
                    if rmm > 0 {
                        retained_cases += 1;
                    }
                    retained_mm += rmm;
                    let _ = &oracle;
                }
            }
        }
    }
    println!("C single_sweep cases={cases} warm_mm={warm_mm} new_mm={new_mm} retained_mm={retained_mm} retained_bad_cases={retained_cases}");
    let mut multi_cases = 0usize;
    let mut multi_new_mm = 0usize;
    let mut multi_retained_mm = 0usize;
    let mut undo_cases = 0usize;
    let mut undo_mm = 0usize;
    for text in &corpus {
        let bounds = boundaries(text);
        let n = bounds.len();
        for i in 0..n {
            for j in i..n {
                for k in j..n {
                    for l in k..n {
                        if (i + j + k + l) % 7 == 0 {
                            multi_cases += 1;
                            let e1 = TextEdit::replace(bounds[i], bounds[j], "x\n").unwrap();
                            let e2 = TextEdit::replace(bounds[k], bounds[l], "\r").unwrap();
                            let edits = vec![e1.clone(), e2.clone()];
                            let new_text = apply_edits_to_string(text, &edits).unwrap();
                            let c0 = DocCoords::new(text);
                            warm_mm += compare_all(&c0, text, &mut examples);
                            let retained = c0.clone();
                            let mut rope = c0.rope().clone();
                            apply_edits_to_rope(&mut rope, &edits).unwrap();
                            let c1 = c0.apply_edit(rope, &edits);
                            multi_new_mm += compare_all(&c1, &new_text, &mut examples);
                            multi_retained_mm += compare_all(&retained, text, &mut examples);
                        }
                        if (i * 3 + j + k * 5 + l) % 11 == 0 {
                            undo_cases += 1;
                            let repl = "z\r\n";
                            let e1 = TextEdit::replace(bounds[i], bounds[j], repl).unwrap();
                            let c0 = DocCoords::new(text);
                            warm_mm += compare_all(&c0, text, &mut examples);
                            let _new_text = apply_edits_to_string(text, std::slice::from_ref(&e1)).unwrap();
                            let c1 = apply_single(&c0, &e1);
                            let undo = TextEdit::replace(bounds[i], bounds[i] + repl.len() as u32, &text[oracle_byte(text, bounds[i])..oracle_byte(text, bounds[j])]).unwrap();
                            let c2 = apply_single(&c1, &undo);
                            undo_mm += compare_all(&c2, text, &mut examples);
                            let _ = (k, l);
                        }
                    }
                }
            }
        }
    }
    println!("C2 multi cases={multi_cases} new_mm={multi_new_mm} retained_mm={multi_retained_mm} undo_cases={undo_cases} undo_mm={undo_mm} warm_mm_total={warm_mm}");
    print_examples("C", &examples);
}

fn oracle_byte(text: &str, unit: u32) -> usize {
    let mut acc = 0u32;
    for (idx, ch) in text.char_indices() {
        if acc == unit {
            return idx;
        }
        acc += ch.len_utf16() as u32;
    }
    text.len()
}

fn check_targeted(
    coords: &DocCoords,
    text: &str,
    oracle: &Oracle,
    bytes: &[usize],
    examples: &mut Vec<String>,
) -> usize {
    let mut mismatches = 0usize;
    for &b in bytes {
        if b > text.len() {
            continue;
        }
        mismatches += eq(
            coords.byte_to_line_col(b as u32),
            oracle.byte_to_line_col(b),
            "targeted_byte_to_line_col",
            text,
            examples,
        );
        mismatches += eq(
            coords.byte_to_line_col_byte(b as u32),
            oracle.byte_to_line_col_byte(b),
            "targeted_byte_to_line_col_byte",
            text,
            examples,
        );
    }
    mismatches
}

fn section_d() {
    let mut examples: Vec<String> = Vec::new();
    let mut cases = 0usize;
    let mut mismatches = 0usize;
    for n in 0..=6000usize {
        for kind in 0..3 {
            cases += 1;
            let filler = "a".repeat(n);
            let text = match kind {
                0 => format!("{filler}\r\n{}\n{}", "b".repeat(17), "c".repeat(17)),
                1 => format!("{filler}\r{}", "b".repeat(17)),
                _ => format!("{filler}\n{}", "b".repeat(17)),
            };
            let oracle = Oracle::new(&text);
            let coords = DocCoords::new(&text);
            let mut bytes: Vec<usize> = vec![n.saturating_sub(1), n, n + 1, n + 2, n + 3, text.len().saturating_sub(1), text.len()];
            bytes.dedup();
            mismatches += check_targeted(&coords, &text, &oracle, &bytes, &mut examples);
            if coords.len_lines() != oracle.starts.len() {
                mismatches += 1;
                note(&mut examples, format!("D len_lines n={n} kind={kind} got={} want={}", coords.len_lines(), oracle.starts.len()));
            }
        }
    }
    for k in 0..3000usize {
        cases += 1;
        let prefix = "\u{e9}".repeat(k);
        let at = prefix.len();
        let text = format!("{prefix}\r\n{}", "b".repeat(19));
        let oracle = Oracle::new(&text);
        let coords = DocCoords::new(&text);
        mismatches += check_targeted(&coords, &text, &oracle, &[at.saturating_sub(1), at, at + 1, at + 2], &mut examples);
    }
    for k in 0..2000usize {
        cases += 1;
        let prefix = "\u{1f980}".repeat(k);
        let at = prefix.len();
        let text = format!("{prefix}\r\n{}", "b".repeat(19));
        let oracle = Oracle::new(&text);
        let coords = DocCoords::new(&text);
        mismatches += check_targeted(&coords, &text, &oracle, &[at.saturating_sub(1), at, at + 1, at + 2], &mut examples);
    }
    for k in 0..3000usize {
        cases += 1;
        let prefix = "word\n".repeat(2000);
        let at = prefix.len() + k;
        let text = format!("{prefix}{}\r\nb", "a".repeat(k));
        let oracle = Oracle::new(&text);
        let coords = DocCoords::new(&text);
        mismatches += check_targeted(&coords, &text, &oracle, &[at.saturating_sub(1), at, at + 1, at + 2], &mut examples);
    }
    println!("D chunk_boundary cases={cases} mismatches={mismatches}");
    print_examples("D", &examples);
}

fn section_e() {
    let mut text = String::new();
    for i in 0..200usize {
        text.push_str(&format!("line{i:03}xxxxx\n"));
    }
    let oracle = Oracle::new(&text);
    let c0 = DocCoords::new(&text);
    let mut examples: Vec<String> = Vec::new();
    let warm = compare_all(&c0, &text, &mut examples);
    let retained = Arc::new(c0.clone());
    let mid100 = oracle.starts[100] + 3;
    let mid150 = oracle.starts[150] + 2;
    let want100 = c0.byte_to_line_col(mid100 as u32).unwrap();
    let want150 = c0.byte_to_line_col(mid150 as u32).unwrap();
    let want_byte100 = oracle.line_col_to_byte(100, 3).unwrap();
    let want_byte150 = oracle.line_col_to_byte(150, 2).unwrap();
    let want_u16_100 = oracle.byte_to_u16(mid100).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mismatches = Arc::new(AtomicU64::new(0));
    let checks = Arc::new(AtomicU64::new(0));
    let first: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for _ in 0..3 {
        let retained = Arc::clone(&retained);
        let stop = Arc::clone(&stop);
        let mismatches = Arc::clone(&mismatches);
        let checks = Arc::clone(&checks);
        let first = Arc::clone(&first);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            while !stop.load(Ordering::Relaxed) {
                checks.fetch_add(1, Ordering::Relaxed);
                let got = retained.byte_to_line_col(mid100 as u32);
                if got.as_ref().map(|v| (v.line, v.column_utf16)) != Ok((want100.line, want100.column_utf16)) {
                    mismatches.fetch_add(1, Ordering::Relaxed);
                    let mut slot = first.lock().unwrap();
                    if slot.is_none() {
                        *slot = Some(format!("byte_to_line_col mid100 got={got:?} want={want100:?}"));
                    }
                }
                checks.fetch_add(1, Ordering::Relaxed);
                let got = retained.line_col_to_byte(LineCol::new(100, 3));
                if got != Ok(want_byte100 as u32) {
                    mismatches.fetch_add(1, Ordering::Relaxed);
                    let mut slot = first.lock().unwrap();
                    if slot.is_none() {
                        *slot = Some(format!("line_col_to_byte 100,3 got={got:?} want=Ok({want_byte100})"));
                    }
                }
                checks.fetch_add(1, Ordering::Relaxed);
                let got = retained.byte_to_line_col(mid150 as u32);
                if got.as_ref().map(|v| (v.line, v.column_utf16)) != Ok((want150.line, want150.column_utf16)) {
                    mismatches.fetch_add(1, Ordering::Relaxed);
                    let mut slot = first.lock().unwrap();
                    if slot.is_none() {
                        *slot = Some(format!("byte_to_line_col mid150 got={got:?} want={want150:?}"));
                    }
                }
                checks.fetch_add(1, Ordering::Relaxed);
                let got = retained.line_col_to_byte(LineCol::new(150, 2));
                if got != Ok(want_byte150 as u32) {
                    mismatches.fetch_add(1, Ordering::Relaxed);
                    let mut slot = first.lock().unwrap();
                    if slot.is_none() {
                        *slot = Some(format!("line_col_to_byte 150,2 got={got:?} want=Ok({want_byte150})"));
                    }
                }
                checks.fetch_add(1, Ordering::Relaxed);
                let got = retained.utf16_to_line_col(want_u16_100 as u32);
                if got.as_ref().map(|v| (v.line, v.column_utf16)) != Ok((want100.line, want100.column_utf16)) {
                    mismatches.fetch_add(1, Ordering::Relaxed);
                    let mut slot = first.lock().unwrap();
                    if slot.is_none() {
                        *slot = Some(format!("utf16_to_line_col got={got:?} want={want100:?}"));
                    }
                }
            }
        }));
    }
    barrier.wait();
    let mut cur = c0.clone();
    for step in 0..240usize {
        let edit = if step % 2 == 0 {
            TextEdit::insert(0, "x")
        } else {
            TextEdit::delete(0, 1).unwrap()
        };
        cur = apply_single(&cur, &edit);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    stop.store(true, Ordering::Relaxed);
    for handle in handles {
        handle.join().unwrap();
    }
    println!(
        "E concurrent_retained warm_mm={warm} checks={} mismatches={} first={:?}",
        checks.load(Ordering::Relaxed),
        mismatches.load(Ordering::Relaxed),
        first.lock().unwrap().clone()
    );
    print_examples("E", &examples);
}

fn section_f() {
    let mut examples: Vec<String> = Vec::new();
    let text = "aa\r\nbb\ncc\rdd\n";
    let sync = DocumentSync::new(SyncConfig::default());
    let doc = DocId::new(910_503);
    sync.did_open(doc, "file:///w49f.rs", "rust", text).unwrap();
    sync.set_server_params(doc, PositionEncoding::Utf16, SyncKind::Full);
    let warm = compare_all(&sync.coords(doc).unwrap(), text, &mut examples);
    let len16 = sync.coords(doc).unwrap().len_utf16();
    let delta = make_delta(doc, 0, vec![TextEdit::delete(3, 4).unwrap()], len16 - 1);
    let res = sync.did_change(&delta);
    let want = "aa\rbb\ncc\rdd\n";
    let snapshot_ok = sync.text_snapshot(doc).as_deref() == Some(want);
    let flushed = sync.flush_due(Instant::now(), true).unwrap();
    let flush_text_ok = flushed.iter().any(|out| out.changes.iter().any(|c| c.text.as_ref() == want));
    let new_mm = compare_all(&sync.coords(doc).unwrap(), want, &mut examples);
    println!(
        "F flush_full warm_mm={warm} did_change_ok={} snapshot_ok={snapshot_ok} flush_full_text_ok={flush_text_ok} new_mm={new_mm} flush_batches={}",
        res.is_ok(),
        flushed.len()
    );
    let config = SyncConfig {
        max_changes: 1,
        ..SyncConfig::default()
    };
    let sync2 = DocumentSync::new(config);
    let doc2 = DocId::new(910_504);
    sync2.did_open(doc2, "file:///w49g.rs", "rust", text).unwrap();
    sync2.set_server_params(doc2, PositionEncoding::Utf16, SyncKind::Incremental);
    let len2 = sync2.coords(doc2).unwrap().len_utf16();
    sync2
        .did_change(&make_delta(doc2, 0, vec![TextEdit::insert(0, "x")], len2 + 1))
        .unwrap();
    sync2
        .did_change(&make_delta(doc2, 1, vec![TextEdit::insert(1, "y")], len2 + 2))
        .unwrap();
    let want2 = "xyaa\r\nbb\ncc\rdd\n";
    let flushed2 = sync2.flush_due(Instant::now(), true).unwrap();
    let collapse_ok = flushed2.len() == 1
        && flushed2[0].changes.len() == 1
        && flushed2[0].changes[0].range.is_none()
        && flushed2[0].changes[0].text.as_ref() == want2;
    println!("F2 collapse_full ok={collapse_ok} batches={}", flushed2.len());
    print_examples("F", &examples);
}

fn main() {
    section_a();
    section_b();
    section_c();
    section_d();
    section_e();
    section_f();
}