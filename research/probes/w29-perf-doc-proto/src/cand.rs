use scode_proto::{ChangeOrigin, DocDelta};

#[inline]
fn swar_hsum(x: u64) -> usize {
    let x = (x & 0x00FF_00FF_00FF_00FF).wrapping_add((x >> 8) & 0x00FF_00FF_00FF_00FF);
    let x = (x & 0x0000_FFFF_0000_FFFF).wrapping_add((x >> 16) & 0x0000_FFFF_0000_FFFF);
    let x = (x & 0x0000_0000_FFFF_FFFF).wrapping_add(x >> 32);
    (x & 0xFF) as usize
}

#[inline]
fn swar_cont_ones(x: u64) -> u64 {
    let z = (x & 0xC0C0_C0C0_C0C0_C0C0) ^ 0x8080_8080_8080_8080;
    ((z.wrapping_sub(0x0101_0101_0101_0101)) & !z & 0x8080_8080_8080_8080) >> 7
}

#[inline]
fn swar_leads_ones(x: u64) -> u64 {
    let z = (x & 0xF0F0_F0F0_F0F0_F0F0) ^ 0xF0F0_F0F0_F0F0_F0F0;
    ((z.wrapping_sub(0x0101_0101_0101_0101)) & !z & 0x8080_8080_8080_8080) >> 7
}

pub fn utf16_len_bytes_cand(bytes: &[u8]) -> usize {
    if bytes.is_ascii() {
        return bytes.len();
    }
    let mut cont = 0usize;
    let mut leads = 0usize;
    let (blocks, remainder32) = bytes.as_chunks::<32>();
    for block in blocks {
        let mut acc_c = 0u64;
        let mut acc_l = 0u64;
        for part in block.as_chunks::<8>().0 {
            let x = u64::from_le_bytes(*part);
            acc_c += swar_cont_ones(x);
            acc_l += swar_leads_ones(x);
        }
        cont += swar_hsum(acc_c);
        leads += swar_hsum(acc_l);
    }
    let (chunks, remainder) = remainder32.as_chunks::<8>();
    for chunk in chunks {
        let x = u64::from_le_bytes(*chunk);
        cont += swar_cont_ones(x).count_ones() as usize;
        leads += swar_leads_ones(x).count_ones() as usize;
    }
    for &b in remainder {
        cont += usize::from((b & 0xC0) == 0x80);
        leads += usize::from(b >= 0xF0);
    }
    bytes.len() - cont + leads
}

pub fn utf16_len_u32_cand(text: &str) -> u32 {
    let bytes = text.as_bytes();
    if text.is_ascii() {
        return u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    }
    if bytes.len() < 32 {
        let mut units = 0u32;
        for &b in bytes {
            units += u32::from((b & 0xC0) != 0x80) + u32::from(b >= 0xF0);
        }
        return units;
    }
    u32::try_from(utf16_len_bytes_cand(bytes)).unwrap_or(u32::MAX)
}

#[inline]
fn utf8_len_from_lead(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >= 0xF0 {
        4
    } else if b >= 0xE0 {
        3
    } else {
        2
    }
}

pub fn utf16_to_byte_cand(s: &str, target: usize) -> Result<usize, String> {
    let bytes = s.as_bytes();
    if s.is_ascii() {
        if target <= bytes.len() {
            return Ok(target);
        }
        return Err(format!(
            "utf16 offset {target} exceeds string utf16 length {}",
            bytes.len()
        ));
    }
    let mut units = 0usize;
    let mut idx = 0usize;
    while units < target {
        if idx >= bytes.len() {
            return Err(format!(
                "utf16 offset {target} exceeds string utf16 length {}",
                scode_doc::utf16_len_str(s)
            ));
        }
        let remaining = &bytes[idx..];
        let mut block_len = remaining.len().min(32);
        if block_len < remaining.len() {
            while block_len > 0 && (bytes[idx + block_len] & 0xC0) == 0x80 {
                block_len -= 1;
            }
        }
        let block = &bytes[idx..idx + block_len];
        let block_units = utf16_len_bytes_cand(block);
        if units + block_units <= target {
            units += block_units;
            idx += block_len;
            continue;
        }
        while units < target {
            let b = bytes[idx];
            let char_len = utf8_len_from_lead(b);
            let width = if char_len == 4 { 2 } else { 1 };
            if units + width > target {
                return Err(format!(
                    "utf16 offset {target} splits a surrogate pair"
                ));
            }
            units += width;
            idx += char_len;
        }
    }
    Ok(idx)
}

pub fn hash_line_replica(bytes: &[u8]) -> u64 {
    let mut h = (bytes.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    let (words, tail) = bytes.as_chunks::<8>();
    for word in words {
        h ^= u64::from_le_bytes(*word).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = h.rotate_left(27).wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    if !tail.is_empty() {
        let mut last = 0u64;
        for (i, &b) in tail.iter().enumerate() {
            last |= u64::from(b) << (8 * i);
        }
        h ^= last.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h = h.rotate_left(27).wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 33;
    h = h.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    h ^ (h >> 33)
}

pub fn split_hash_iter(bytes: &[u8]) -> (usize, u64) {
    let mut count = 0usize;
    let mut acc = 0u64;
    let mut start = 0usize;
    let mut iter = memchr::memchr2_iter(b'\n', b'\r', bytes).peekable();
    while let Some(pos) = iter.next() {
        let end = if bytes[pos] == b'\r' {
            if iter.peek() == Some(&(pos + 1)) {
                iter.next();
                pos + 2
            } else {
                pos + 1
            }
        } else {
            pos + 1
        };
        acc ^= hash_line_replica(&bytes[start..end]);
        count += 1;
        start = end;
    }
    if start < bytes.len() {
        acc ^= hash_line_replica(&bytes[start..]);
        count += 1;
    }
    (count, acc)
}

pub fn split_hash_oneshot(bytes: &[u8]) -> (usize, u64) {
    let mut count = 0usize;
    let mut acc = 0u64;
    let mut start = 0usize;
    let mut rest_start = 0usize;
    while let Some(rel) = memchr::memchr2(b'\n', b'\r', &bytes[rest_start..]) {
        let pos = rest_start + rel;
        let end = if bytes[pos] == b'\r'
            && pos + 1 < bytes.len()
            && (bytes[pos + 1] == b'\n' || bytes[pos + 1] == b'\r')
        {
            pos + 2
        } else {
            pos + 1
        };
        acc ^= hash_line_replica(&bytes[start..end]);
        count += 1;
        start = end;
        rest_start = end;
    }
    if start < bytes.len() {
        acc ^= hash_line_replica(&bytes[start..]);
        count += 1;
    }
    (count, acc)
}

pub fn exotic_iter_replica(bytes: &[u8]) -> usize {
    let mut count = memchr::memchr2_iter(0x0B, 0x0C, bytes).count();
    if !bytes.is_ascii() {
        let mut rest = bytes;
        while let Some(i) = memchr::memchr2(0xC2, 0xE2, rest) {
            if rest[i] == 0xC2 {
                if i + 1 < rest.len() && rest[i + 1] == 0x85 {
                    count += 1;
                }
            } else if i + 2 < rest.len() && rest[i + 1] == 0x80 && (rest[i + 2] == 0xA8 || rest[i + 2] == 0xA9) {
                count += 1;
            }
            rest = &rest[i + 1..];
        }
    }
    count
}

fn escape_json_into(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn hand_json_doc_delta(delta: &DocDelta) -> String {
    let origin = match delta.origin {
        ChangeOrigin::UserTyping => "UserTyping",
        ChangeOrigin::Programmatic => "Programmatic",
        ChangeOrigin::ExternalReload => "ExternalReload",
        ChangeOrigin::Resync => "Resync",
    };
    let mut out = String::with_capacity(128);
    out.push_str("{\"doc\":");
    out.push_str(&delta.doc.as_u32().to_string());
    out.push_str(",\"from\":");
    out.push_str(&delta.from.as_u64().to_string());
    out.push_str(",\"to\":");
    out.push_str(&delta.to.as_u64().to_string());
    out.push_str(",\"origin\":");
    escape_json_into(&mut out, origin);
    out.push_str(",\"edits\":[");
    for (i, edit) in delta.edits.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"start_utf16\":");
        out.push_str(&edit.start_utf16.to_string());
        out.push_str(",\"end_utf16\":");
        out.push_str(&edit.end_utf16.to_string());
        out.push_str(",\"new_text\":");
        escape_json_into(&mut out, &edit.new_text);
        out.push('}');
    }
    out.push_str("],\"full_len_utf16\":");
    out.push_str(&delta.full_len_utf16.to_string());
    out.push('}');
    out
}pub fn rope_text_presized(rope: &scode_doc::Rope) -> String {
    let mut out = String::with_capacity(rope.len_bytes());
    for chunk in rope.chunks() {
        out.push_str(chunk);
    }
    out
}

pub fn slice_range_presized(rope: &scode_doc::Rope, start: usize, end: usize) -> String {
    let mut out = String::with_capacity(end - start);
    for chunk in rope.byte_slice(start..end).chunks() {
        out.push_str(chunk);
    }
    out
}

pub fn line_text_cand(rope: &scode_doc::Rope, line: u32) -> Option<String> {
    let line_usize = line as usize;
    if line_usize >= rope.len_lines() {
        return None;
    }
    let start = rope.line_to_byte(line_usize);
    let mut end = if line_usize + 1 < rope.len_lines() {
        rope.line_to_byte(line_usize + 1)
    } else {
        rope.len_bytes()
    };
    let last = if end > start { rope.get_byte(end - 1) } else { None };
    let second_last = if end > start + 1 { rope.get_byte(end - 2) } else { None };
    if second_last == Some(b'\r') && last == Some(b'\n') {
        end -= 2;
    } else if last == Some(b'\n') || last == Some(b'\r') {
        end -= 1;
    }
    Some(slice_range_presized(rope, start, end))
}

pub fn cdc_fold_rate(bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x517c_c1b7_2722_0a95;
    let mut lanes = [0u64; 4];
    let (blocks, _) = bytes.as_chunks::<32>();
    for (i, block) in blocks.iter().enumerate() {
        let words = block.as_chunks::<8>().0;
        let folded = u64::from_le_bytes(words[0])
            ^ u64::from_le_bytes(words[1]).rotate_left(17)
            ^ u64::from_le_bytes(words[2]).rotate_left(34)
            ^ u64::from_le_bytes(words[3]).rotate_left(51);
        let lane = &mut lanes[i & 3];
        *lane = (*lane).rotate_left(5).wrapping_add(0) ^ folded;
        *lane = lane.wrapping_mul(PRIME);
    }
    lanes[0] ^ lanes[1] ^ lanes[2] ^ lanes[3]
}
pub fn hash_line_lanes(bytes: &[u8]) -> u64 {
    let mut lanes = [0u64; 4];
    let (words, tail) = bytes.as_chunks::<8>();
    let (groups, rem) = words.as_chunks::<4>();
    for group in groups {
        for i in 0..4 {
            lanes[i] = (lanes[i].rotate_left(27)
                ^ u64::from_le_bytes(group[i]).wrapping_mul(0xBF58_476D_1CE4_E5B9))
            .wrapping_mul(0x94D0_49BB_1331_11EB);
        }
    }
    for (i, word) in rem.iter().enumerate() {
        lanes[i] = (lanes[i].rotate_left(27)
            ^ u64::from_le_bytes(*word).wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    if !tail.is_empty() {
        let mut last = 0u64;
        for (i, &b) in tail.iter().enumerate() {
            last |= u64::from(b) << (8 * i);
        }
        lanes[0] = (lanes[0].rotate_left(27) ^ last.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    let mut h = (bytes.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ lanes[0];
    h = (h.rotate_left(27) ^ lanes[1]).wrapping_mul(0x94D0_49BB_1331_11EB);
    h = (h.rotate_left(27) ^ lanes[2]).wrapping_mul(0x94D0_49BB_1331_11EB);
    h = (h.rotate_left(27) ^ lanes[3]).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 33;
    h = h.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    h ^ (h >> 33)
}

pub fn split_hash_oneshot_lanes(bytes: &[u8]) -> (usize, u64) {
    let mut count = 0usize;
    let mut acc = 0u64;
    let mut start = 0usize;
    let mut rest_start = 0usize;
    while let Some(rel) = memchr::memchr2(b'\n', b'\r', &bytes[rest_start..]) {
        let pos = rest_start + rel;
        let end = if bytes[pos] == b'\r'
            && pos + 1 < bytes.len()
            && (bytes[pos + 1] == b'\n' || bytes[pos + 1] == b'\r')
        {
            pos + 2
        } else {
            pos + 1
        };
        acc ^= hash_line_lanes(&bytes[start..end]);
        count += 1;
        start = end;
        rest_start = end;
    }
    if start < bytes.len() {
        acc ^= hash_line_lanes(&bytes[start..]);
        count += 1;
    }
    (count, acc)
}

pub struct FxHasherReplica(pub u64);

impl std::hash::Hasher for FxHasherReplica {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
}

#[derive(Default)]
pub struct FxBuildDefault;

impl std::hash::BuildHasher for FxBuildDefault {
    type Hasher = FxHasherReplica;
    fn build_hasher(&self) -> FxHasherReplica {
        FxHasherReplica(0)
    }
}
