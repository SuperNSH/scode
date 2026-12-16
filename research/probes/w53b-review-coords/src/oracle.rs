use scode_doc::DocCoords;
use scode_proto::{LineCol, LineColByte, ScodeResult};

pub struct Oracle {
    pub starts: Vec<usize>,
    byte_u16: Vec<Option<u32>>,
    u16_byte: Vec<Option<usize>>,
    pub exotic: usize,
    pub total_u16: u32,
    pub text: String,
}

impl Oracle {
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut starts = vec![0usize];
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'\r' {
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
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
            text: text.to_string(),
        }
    }

    pub fn len_lines(&self) -> usize {
        self.starts.len()
    }

    pub fn byte_to_u16(&self, byte: usize) -> Option<usize> {
        self.byte_u16.get(byte).copied().flatten().map(|v| v as usize)
    }

    pub fn utf16_to_byte(&self, unit: usize) -> Option<usize> {
        self.u16_byte.get(unit).copied().flatten()
    }

    pub fn line_of(&self, byte: usize) -> usize {
        self.starts.partition_point(|&s| s <= byte) - 1
    }

    pub fn byte_to_line_col(&self, byte: usize) -> Option<LineCol> {
        let units = self.byte_to_u16(byte)?;
        let line = self.line_of(byte);
        let start_units = self.byte_to_u16(self.starts[line])?;
        Some(LineCol::new(line as u32, (units - start_units) as u32))
    }

    pub fn byte_to_line_col_byte(&self, byte: usize) -> Option<LineColByte> {
        self.byte_to_u16(byte)?;
        let line = self.line_of(byte);
        Some(LineColByte::new(line as u32, (byte - self.starts[line]) as u32))
    }

    pub fn line_bound(&self, line: usize) -> usize {
        self.starts
            .get(line + 1)
            .copied()
            .unwrap_or_else(|| self.byte_u16.len() - 1)
    }

    pub fn line_u16_len(&self, line: usize) -> usize {
        let start = self.byte_to_u16(self.starts[line]).unwrap_or(0);
        let bound = self.byte_to_u16(self.line_bound(line)).unwrap_or(0);
        bound - start
    }

    pub fn line_col_to_byte(&self, line: u32, col: u32) -> Option<usize> {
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

    pub fn line_col_to_u16(&self, line: u32, col: u32) -> Option<usize> {
        self.byte_to_u16(self.line_col_to_byte(line, col)?)
    }

    pub fn line_col_byte_to_byte(&self, line: u32, col_byte: u32) -> Option<usize> {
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

pub fn note(examples: &mut Vec<String>, msg: String) {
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

pub fn print_examples(tag: &str, examples: &[String]) {
    for ex in examples.iter().take(6) {
        println!("{tag} example {ex}");
    }
}

pub fn compare_all(coords: &DocCoords, text: &str, examples: &mut Vec<String>) -> usize {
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
        mismatches += eq(coords.byte_to_utf16(byte), oracle.byte_to_u16(b).map(|v| v as u32), "byte_to_utf16", text, examples);
        mismatches += eq(coords.byte_to_line_col(byte), oracle.byte_to_line_col(b), "byte_to_line_col", text, examples);
        mismatches += eq(coords.byte_to_line_col_byte(byte), oracle.byte_to_line_col_byte(b), "byte_to_line_col_byte", text, examples);
    }
    for unit in 0..=oracle.total_u16.saturating_add(1) {
        let u = unit as usize;
        mismatches += eq(coords.utf16_to_byte(unit), oracle.utf16_to_byte(u).map(|v| v as u32), "utf16_to_byte", text, examples);
        let want_lc = oracle
            .utf16_to_byte(u)
            .and_then(|b| oracle.byte_to_line_col(b));
        mismatches += eq(coords.utf16_to_line_col(unit), want_lc, "utf16_to_line_col", text, examples);
        mismatches += eq(coords.line_col_to_utf16(LineCol::new(0, unit)), oracle.line_col_to_u16(0, unit).map(|v| v as u32), "line_col_to_utf16_line0", text, examples);
    }
    let mut line_cols: Vec<LineCol> = Vec::new();
    for line in 0..=(oracle.starts.len() as u32).saturating_add(1) {
        let llen = if (line as usize) < oracle.starts.len() { oracle.line_u16_len(line as usize) as u32 } else { 0 };
        for col in 0..=(llen + 2) {
            let pos = LineCol::new(line, col);
            line_cols.push(pos);
            mismatches += eq(coords.line_col_to_byte(pos), oracle.line_col_to_byte(line, col).map(|v| v as u32), "line_col_to_byte", text, examples);
            mismatches += eq(coords.line_col_to_utf16(pos), oracle.line_col_to_u16(line, col).map(|v| v as u32), "line_col_to_utf16", text, examples);
        }
        let start = oracle.starts.get(line as usize).copied().unwrap_or(text.len());
        let bound = oracle.line_bound(line as usize);
        for col_byte in 0..=((bound - start) as u32 + 2) {
            mismatches += eq(coords.line_col_byte_to_byte(LineColByte::new(line, col_byte)), oracle.line_col_byte_to_byte(line, col_byte).map(|v| v as u32), "line_col_byte_to_byte", text, examples);
        }
    }
    mismatches += eq(coords.byte_to_line_col(u32::MAX), None, "byte_to_line_col_max", text, examples);
    mismatches += eq(coords.utf16_to_byte(u32::MAX), None, "utf16_to_byte_max", text, examples);
    let all_bytes: Vec<u32> = (0..=(text.len() as u32)).collect();
    let all_units: Vec<u32> = (0..=oracle.total_u16).collect();
    let mut out_lc: Vec<LineCol> = Vec::new();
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
    let batch_res = coords.batch_byte_to_line_col(&all_bytes, &mut out_lc);
    if out_lc != want_lc || batch_res.is_err() != want_err {
        mismatches += 1;
        note(examples, format!("batch_byte_to_line_col text={text:?} got_err={} want_err={want_err} got_len={} want_len={}", batch_res.is_err(), out_lc.len(), want_lc.len()));
    }
    let mut out_u32: Vec<u32> = Vec::new();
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
    let batch_res = coords.batch_line_col_to_byte(&line_cols, &mut out_u32);
    if out_u32 != want_u32 || batch_res.is_err() != want_err {
        mismatches += 1;
        note(examples, format!("batch_line_col_to_byte text={text:?} got_err={} want_err={want_err} got_len={} want_len={}", batch_res.is_err(), out_u32.len(), want_u32.len()));
    }
    let mut out_u32: Vec<u32> = Vec::new();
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
    let batch_res = coords.batch_byte_to_utf16(&all_bytes, &mut out_u32);
    if out_u32 != want_u32 || batch_res.is_err() != want_err {
        mismatches += 1;
        note(examples, format!("batch_byte_to_utf16 text={text:?} got_err={} want_err={want_err} got_len={} want_len={}", batch_res.is_err(), out_u32.len(), want_u32.len()));
    }
    let mut out_u32: Vec<u32> = Vec::new();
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
    let batch_res = coords.batch_utf16_to_byte(&all_units, &mut out_u32);
    if out_u32 != want_u32 || batch_res.is_err() != want_err {
        mismatches += 1;
        note(examples, format!("batch_utf16_to_byte text={text:?} got_err={} want_err={want_err} got_len={} want_len={}", batch_res.is_err(), out_u32.len(), want_u32.len()));
    }
    mismatches
}

pub fn boundaries(text: &str) -> Vec<u32> {
    let mut out = vec![0u32];
    let mut acc = 0u32;
    for ch in text.chars() {
        acc += ch.len_utf16() as u32;
        out.push(acc);
    }
    out
}
