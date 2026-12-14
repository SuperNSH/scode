//! Fast, deterministic, pure-safe 64-bit content and block hashing.
//!
//! Hashing is never used as the sole equality oracle for document
//! content in correctness-critical paths: callers that reconcile an
//! editor echo (or verify a diff tier) also compare the exact bytes.
//! The hash is a fast pre-filter and block-matching key only.

use ropey::Rope;
use std::ops::Range;

use crate::coords;

const PRIME: u64 = 0x517c_c1b7_2722_0a95;
const AVALANCHE: u64 = 0xd6e8_feb8_6659_fd93;

/// Streaming 64-bit hasher with four independent FxHash-style
/// multiply-rotate lanes (4-lane SIMD-friendly core, pure safe Rust).
///
/// The stream is processed in 32-byte blocks: the four `u64` words
/// of each block feed lanes 0..3 respectively (lane = absolute word
/// index mod 4), so the four multiply chains are independent and
/// the CPU can pipeline them. `write` calls may split the input at
/// any byte offset: bytes that do not yet complete a 32-byte block
/// are held in a 32-byte tail buffer, so blocks are always formed
/// from the start of the stream and the result depends only on the
/// concatenated byte stream, never on how the caller chunked the
/// writes. This is what makes `hash_rope` (fed rope-chunk by
/// rope-chunk, at arbitrary chunk boundaries) agree with
/// `hash_bytes` on the same bytes.
#[derive(Clone, Debug, Default)]
pub struct FastHasher64 {
    lanes: [u64; 4],
    tail: [u8; 32],
    tail_len: u8,
    total_len: u64,
}

impl FastHasher64 {
    /// Creates a hasher in the initial (empty-stream) state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lanes: [0; 4],
            tail: [0; 32],
            tail_len: 0,
            total_len: 0,
        }
    }

    #[inline]
    fn mix(state: u64, word: u64) -> u64 {
        (state.rotate_left(5) ^ word).wrapping_mul(PRIME)
    }

    #[inline(always)]
    fn process_block(&mut self, block: &[u8; 32]) {
        let (words, _) = block.as_chunks::<8>();
        self.lanes[0] = Self::mix(self.lanes[0], u64::from_le_bytes(words[0]));
        self.lanes[1] = Self::mix(self.lanes[1], u64::from_le_bytes(words[1]));
        self.lanes[2] = Self::mix(self.lanes[2], u64::from_le_bytes(words[2]));
        self.lanes[3] = Self::mix(self.lanes[3], u64::from_le_bytes(words[3]));
    }

    /// Feeds `bytes` into the stream.
    pub fn write(&mut self, bytes: &[u8]) {
        self.total_len = self.total_len.saturating_add(bytes.len() as u64);
        let mut rest = bytes;

        if self.tail_len > 0 {
            let start = self.tail_len as usize;
            let need = (32 - start).min(rest.len());
            self.tail[start..start + need].copy_from_slice(&rest[..need]);
            self.tail_len += need as u8;
            rest = &rest[need..];
            if self.tail_len == 32 {
                let block = self.tail;
                self.tail_len = 0;
                self.process_block(&block);
            }
            if rest.is_empty() {
                return;
            }
        }

        let (blocks, remainder) = rest.as_chunks::<32>();
        for block in blocks {
            self.process_block(block);
        }
        self.tail[..remainder.len()].copy_from_slice(remainder);
        self.tail_len = remainder.len() as u8;
    }

    /// Whether no partial block is buffered, i.e. `write_block` may be
    /// used for the next whole block.
    #[inline(always)]
    pub(crate) fn tail_is_empty(&self) -> bool {
        self.tail_len == 0
    }

    /// Feeds one aligned 32-byte block (fast path for callers
    /// that only ever feed whole blocks, e.g. the CDC scanner).
    /// Equivalent to `write(block)` when no tail is buffered.
    #[inline(always)]
    pub(crate) fn write_block(&mut self, block: &[u8; 32]) {
        debug_assert_eq!(self.tail_len, 0);
        self.total_len = self.total_len.saturating_add(32);
        self.process_block(block);
    }

    /// Feeds one `u64` into the stream (identical to writing its
    /// little-endian bytes).
    pub fn write_u64(&mut self, value: u64) {
        self.write(&value.to_le_bytes());
    }

    /// Finishes the hash. The buffered tail (fewer than 32 bytes
    /// that never completed a block) is mixed into its lanes here,
    /// zero-padded; mixing the total length makes trailing zero
    /// bytes significant.
    #[must_use]
    pub fn finish(&self) -> u64 {
        let mut lanes = self.lanes;
        if self.tail_len > 0 {
            let tail_len = self.tail_len as usize;
            let mut block = [0u8; 32];
            block[..tail_len].copy_from_slice(&self.tail[..tail_len]);
            let (words, _) = block.as_chunks::<8>();
            for (index, lane) in lanes.iter_mut().enumerate().take(tail_len.div_ceil(8)) {
                *lane = Self::mix(*lane, u64::from_le_bytes(words[index]));
            }
        }
        let mut h = lanes[0];
        h = Self::mix(h, lanes[1]);
        h = Self::mix(h, lanes[2]);
        h = Self::mix(h, lanes[3]);
        h ^= self.total_len.wrapping_mul(PRIME);
        h ^= h >> 32;
        h = h.wrapping_mul(AVALANCHE);
        h ^= h >> 32;
        h
    }

    /// Hashes a byte slice in one call.
    #[must_use]
    pub fn hash_bytes(bytes: &[u8]) -> u64 {
        let mut hasher = Self::new();
        hasher.write(bytes);
        hasher.finish()
    }
}

/// Hashes `bytes` with [`FastHasher64`].
#[must_use]
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    FastHasher64::hash_bytes(bytes)
}

/// Hashes a whole rope chunk-by-chunk with zero copies.
#[must_use]
pub fn hash_rope(rope: &Rope) -> u64 {
    let mut hasher = FastHasher64::new();
    for chunk in rope.chunks() {
        hasher.write(chunk.as_bytes());
    }
    hasher.finish()
}

/// Aligns `offset` (already clamped to the rope length) down to a
/// char boundary. Never panics.
fn align_down_rope(rope: &Rope, offset: usize) -> usize {
    let offset = offset.min(rope.len_bytes());
    match rope.try_byte_to_char(offset) {
        Ok(chars) => rope.try_char_to_byte(chars).unwrap_or(rope.len_bytes()),
        Err(_) => rope.len_bytes(),
    }
}

/// Validating form of [`hash_rope_range`]: rejects inverted and
/// out-of-bounds ranges and ranges that split a char with `E_PARSE`.
pub fn try_hash_rope_range(rope: &Rope, byte_range: Range<usize>) -> scode_proto::ScodeResult<u64> {
    use scode_proto::ScodeError;
    if byte_range.start > byte_range.end {
        return Err(ScodeError::invalid_range(format!(
            "hash range start {} > end {}",
            byte_range.start, byte_range.end
        )));
    }
    if byte_range.end > rope.len_bytes() {
        return Err(ScodeError::out_of_bounds(format!(
            "hash range end {} exceeds document length {}",
            byte_range.end,
            rope.len_bytes()
        )));
    }
    for &offset in [&byte_range.start, &byte_range.end] {
        let chars = rope.try_byte_to_char(offset).map_err(|_| {
            ScodeError::out_of_bounds(format!("hash range offset {offset} out of bounds"))
        })?;
        if rope.try_char_to_byte(chars).ok() != Some(offset) {
            return Err(ScodeError::invalid_range(format!(
                "hash range offset {offset} is not a char boundary"
            )));
        }
    }
    let mut hasher = FastHasher64::new();
    for chunk in rope.byte_slice(byte_range).chunks() {
        hasher.write(chunk.as_bytes());
    }
    Ok(hasher.finish())
}

/// Hashes the rope bytes in `byte_range`.
///
/// The range is clamped into bounds and aligned down to char
/// boundaries, so this never panics (see [`try_hash_rope_range`]
/// for the validating form).
#[must_use]
pub fn hash_rope_range(rope: &Rope, byte_range: Range<usize>) -> u64 {
    let start = align_down_rope(rope, byte_range.start);
    let mut end = align_down_rope(rope, byte_range.end);
    if end < start {
        end = start;
    }
    try_hash_rope_range(rope, start..end).unwrap_or_else(|_| hash_bytes(b""))
}

#[inline]
pub(crate) fn u32_saturating(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// One line-aligned block of a document and its content hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockHash {
    /// Start byte offset of the block (inclusive).
    pub start_byte: u32,
    /// End byte offset of the block (exclusive): the start of the
    /// next block or the end of the hashed range.
    pub end_byte: u32,
    /// [`FastHasher64`] hash of the block's bytes.
    pub hash: u64,
}

impl BlockHash {
    /// Number of bytes covered by this block.
    #[must_use]
    pub const fn len(self) -> u32 {
        self.end_byte.saturating_sub(self.start_byte)
    }

    /// Whether this block covers no bytes.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }
}

/// Line-aligned block index for large documents.
///
/// Blocks target `block_size_bytes` (default 16 KiB) but always end
/// at a line boundary (or a char boundary when a single line is
/// longer than the target), so identical block hashes in two
/// versions mean the same lines matched. Built on demand; the
/// large-file diff tier rebuilds it through a reused index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockHashIndex {
    /// Target block size in bytes used when this index was built.
    pub block_size_bytes: usize,
    /// The blocks, in document order, covering the hashed range.
    pub blocks: Vec<BlockHash>,
}

impl Default for BlockHashIndex {
    fn default() -> Self {
        Self {
            block_size_bytes: 16 * 1024,
            blocks: Vec::new(),
        }
    }
}

/// Clipped line segments covering `[range_start, range_end)`.
fn clipped_segments(
    line_starts: &[u32],
    range_start: usize,
    range_end: usize,
    total_len: usize,
) -> Vec<(usize, usize)> {
    let mut segments = Vec::new();
    if range_start >= range_end {
        return segments;
    }
    if line_starts.is_empty() {
        segments.push((range_start, range_end));
        return segments;
    }
    for (index, &start) in line_starts.iter().enumerate() {
        let seg_start = start as usize;
        let seg_end = line_starts
            .get(index + 1)
            .map_or(total_len, |&next| next as usize);
        let clipped_start = seg_start.max(range_start);
        let clipped_end = seg_end.min(range_end);
        if clipped_start < clipped_end {
            segments.push((clipped_start, clipped_end));
        }
    }
    if segments.is_empty() {
        segments.push((range_start, range_end));
    }
    segments
}

/// Fills `out` (cleared first) with blocks covering the range.
fn build_blocks_into(
    range_start: usize,
    range_end: usize,
    segments: &[(usize, usize)],
    target: usize,
    is_boundary: &dyn Fn(usize) -> bool,
    hash_block: &dyn Fn(usize, usize) -> u64,
    out: &mut Vec<BlockHash>,
) {
    out.clear();
    let target = target.max(1);
    let push = |out: &mut Vec<BlockHash>, start: usize, end: usize| {
        out.push(BlockHash {
            start_byte: u32_saturating(start),
            end_byte: u32_saturating(end),
            hash: hash_block(start, end),
        });
    };
    if range_start >= range_end {
        push(out, range_start, range_end);
        return;
    }
    let mut block_start = range_start;
    for &(seg_start, seg_end) in segments {
        if seg_end <= seg_start {
            continue;
        }
        if seg_end - seg_start > target {
            if seg_start > block_start {
                push(out, block_start, seg_start);
            }
            let mut cur = seg_start;
            while seg_end - cur > target {
                let mut take = cur + target;
                while take > cur && !is_boundary(take) {
                    take -= 1;
                }
                if take == cur {
                    take = cur + 1;
                    while take < seg_end && !is_boundary(take) {
                        take += 1;
                    }
                }
                push(out, cur, take);
                cur = take;
            }
            block_start = cur;
        } else if seg_end > block_start && seg_end < range_end && seg_end - block_start >= target {
            push(out, block_start, seg_end);
            block_start = seg_end;
        }
    }
    if block_start < range_end {
        push(out, block_start, range_end);
    } else if out.is_empty() {
        push(out, range_start, range_end);
    }
}

impl BlockHashIndex {
    /// Creates an empty index with the given target block size.
    #[must_use]
    pub fn new(block_size_bytes: usize) -> Self {
        Self {
            block_size_bytes: block_size_bytes.max(1),
            blocks: Vec::new(),
        }
    }

    /// Builds an index over a whole rope.
    #[must_use]
    pub fn build(rope: &Rope, block_size_bytes: usize) -> Self {
        Self::build_range(rope, 0..rope.len_bytes(), block_size_bytes)
    }

    /// Builds an index over a whole string.
    #[must_use]
    pub fn build_str(text: &str, block_size_bytes: usize) -> Self {
        Self::build_str_range(text, 0..text.len(), block_size_bytes)
    }

    /// Builds an index over a byte range of a rope (clamped and
    /// aligned to char boundaries). Block offsets are absolute rope
    /// byte offsets.
    #[must_use]
    pub fn build_range(rope: &Rope, byte_range: Range<usize>, block_size_bytes: usize) -> Self {
        let mut index = Self::new(block_size_bytes);
        index.rebuild_range(rope, byte_range, block_size_bytes);
        index
    }

    /// Builds an index over a byte range of a string (clamped and
    /// aligned to char boundaries). Block offsets are absolute
    /// string byte offsets.
    #[must_use]
    pub fn build_str_range(text: &str, byte_range: Range<usize>, block_size_bytes: usize) -> Self {
        let mut index = Self::new(block_size_bytes);
        index.rebuild_str_range(text, byte_range, block_size_bytes);
        index
    }

    /// Rebuilds this index over a rope range, reusing the block
    /// allocation.
    pub fn rebuild_range(
        &mut self,
        rope: &Rope,
        byte_range: Range<usize>,
        block_size_bytes: usize,
    ) {
        self.block_size_bytes = block_size_bytes.max(1);
        let start = align_down_rope(rope, byte_range.start.min(rope.len_bytes()));
        let mut end = align_down_rope(rope, byte_range.end.min(rope.len_bytes()));
        if end < start {
            end = start;
        }
        let starts = coords::line_starts_for_rope(rope);
        let segments = clipped_segments(&starts, start, end, rope.len_bytes());
        build_blocks_into(
            start,
            end,
            &segments,
            self.block_size_bytes,
            &|offset| coords::is_byte_char_boundary(rope, offset),
            &|s, e| hash_rope_range(rope, s..e),
            &mut self.blocks,
        );
    }

    /// Rebuilds this index over a string range, reusing the block
    /// allocation.
    pub fn rebuild_str_range(
        &mut self,
        text: &str,
        byte_range: Range<usize>,
        block_size_bytes: usize,
    ) {
        self.block_size_bytes = block_size_bytes.max(1);
        let mut start = byte_range.start.min(text.len());
        while start > 0 && !text.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = byte_range.end.min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        let starts = coords::line_starts_for_str(text);
        let segments = clipped_segments(&starts, start, end, text.len());
        build_blocks_into(
            start,
            end,
            &segments,
            self.block_size_bytes,
            &|offset| offset <= text.len() && text.is_char_boundary(offset),
            &|s, e| hash_bytes(&text.as_bytes()[s..e]),
            &mut self.blocks,
        );
    }

    /// The blocks in document order.
    #[must_use]
    pub fn blocks(&self) -> &[BlockHash] {
        &self.blocks
    }

    /// Number of blocks in the index.
    #[must_use]
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether the index covers no range at all (never built).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Positional dirty ranges: groups of same-index blocks whose
    /// `(hash, len)` content differs, expressed in this index's
    /// byte coordinates. Extra blocks on either side form an
    /// insertion/deletion range at the boundary. Used only as a
    /// coarse diagnostic; the diff engine matches blocks by content.
    #[must_use]
    pub fn dirty_ranges(&self, other: &Self) -> Vec<Range<u32>> {
        let mut ranges = Vec::new();
        let count = self.blocks.len().max(other.blocks.len());
        let mut i = 0;
        while i < count {
            let differs = match (self.blocks.get(i), other.blocks.get(i)) {
                (Some(a), Some(b)) => a.hash != b.hash || a.len() != b.len(),
                _ => true,
            };
            if !differs {
                i += 1;
                continue;
            }
            let first = i;
            while i < count {
                let differs = match (self.blocks.get(i), other.blocks.get(i)) {
                    (Some(a), Some(b)) => a.hash != b.hash || a.len() != b.len(),
                    _ => true,
                };
                if !differs {
                    break;
                }
                i += 1;
            }
            let start = self.blocks.get(first).map_or_else(
                || self.blocks.last().map_or(0, |b| b.end_byte),
                |b| b.start_byte,
            );
            let end = self
                .blocks
                .get(i.saturating_sub(1))
                .map_or(start, |b| b.end_byte);
            ranges.push(start..end);
        }
        ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_deterministic_and_sensitive() {
        assert_eq!(hash_bytes(b"hello"), hash_bytes(b"hello"));
        assert_ne!(hash_bytes(b"hello"), hash_bytes(b"hellp"));
        assert_ne!(hash_bytes(b""), hash_bytes(b"\0"));
        assert_ne!(hash_bytes(b"a"), hash_bytes(b"a\0"));
        // Streaming segmentation must not change the result.
        let mut whole = FastHasher64::new();
        whole.write(b"hello world, this is a longer stream!");
        let mut split = FastHasher64::new();
        for piece in [
            b"h".as_slice(),
            b"ello wo".as_slice(),
            b"rld, this is a lo".as_slice(),
            b"nger stream!".as_slice(),
        ] {
            split.write(piece);
        }
        assert_eq!(whole.finish(), split.finish());
        assert_eq!(
            whole.finish(),
            hash_bytes(b"hello world, this is a longer stream!")
        );
    }

    #[test]
    fn hash_streaming_splits_at_every_offset() {
        // Segmentation independence across arbitrary write splits,
        // including splits inside a 32-byte block and mid-word.
        let text = "a\u{4e2d}\u{1f980}bcdefghijklmnopqrstuvwxyz0123456789\n".repeat(3);
        let bytes = text.as_bytes();
        for split in 0..=bytes.len() {
            let mut hasher = FastHasher64::new();
            hasher.write(&bytes[..split]);
            hasher.write(&bytes[split..]);
            assert_eq!(hasher.finish(), hash_bytes(bytes), "split {split}");
        }
        let mut bytewise = FastHasher64::new();
        for &b in bytes {
            bytewise.write(&[b]);
        }
        assert_eq!(bytewise.finish(), hash_bytes(bytes));
        // write_u64 is identical to writing its little-endian bytes.
        let mut via_u64 = FastHasher64::new();
        via_u64.write_u64(0x0123_4567_89ab_cdef);
        assert_eq!(
            via_u64.finish(),
            hash_bytes(&0x0123_4567_89ab_cdefu64.to_le_bytes())
        );
    }

    #[test]
    fn hash_rope_large_agrees_with_hash_bytes() {
        // Large enough to span many rope chunks: chunk boundaries
        // land at arbitrary offsets inside 32-byte hash blocks.
        let text = "line with some content \u{4e2d}\u{1f980} here\n".repeat(20_000);
        let rope = Rope::from_str(&text);
        assert!(rope.chunks().count() > 1);
        assert_eq!(hash_rope(&rope), hash_bytes(text.as_bytes()));
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)] // inverted ranges are the point
    fn hash_rope_agrees_with_hash_bytes() {
        let text = "a\u{4e2d}\u{1f980}bc\nsecond line\r\nthird";
        let rope = Rope::from_str(text);
        assert_eq!(hash_rope(&rope), hash_bytes(text.as_bytes()));
        assert_eq!(
            hash_rope_range(&rope, 0..text.len()),
            hash_bytes(text.as_bytes())
        );
        // Invalid ranges clamp instead of panicking.
        let _ = hash_rope_range(&rope, 100..10);
        let _ = hash_rope_range(&rope, 1..usize::MAX);
        assert!(try_hash_rope_range(&rope, 10..5).is_err());
        assert!(try_hash_rope_range(&rope, 0..usize::MAX).is_err());
    }

    #[test]
    fn block_index_covers_range_line_aligned() {
        let mut text = String::new();
        for i in 0..200 {
            text.push_str(&format!("line {i} abcdefghij\n"));
        }
        let rope = Rope::from_str(&text);
        let index = BlockHashIndex::build(&rope, 256);
        assert!(!index.is_empty());
        assert_eq!(index.blocks[0].start_byte, 0);
        assert_eq!(index.blocks.last().unwrap().end_byte as usize, text.len());
        for window in index.blocks.windows(2) {
            assert_eq!(window[0].end_byte, window[1].start_byte);
        }
        // Every block except possibly the last ends after a newline.
        for block in &index.blocks[..index.blocks.len().saturating_sub(1)] {
            let slice = &text[block.start_byte as usize..block.end_byte as usize];
            assert!(slice.ends_with('\n'), "{slice:?}");
            assert_eq!(block.hash, hash_bytes(slice.as_bytes()));
        }
        let empty = BlockHashIndex::build_str("", 256);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty.blocks[0].hash, hash_bytes(b""));
    }

    #[test]
    fn block_index_handles_single_long_line() {
        let text = "x".repeat(10_000);
        let rope = Rope::from_str(&text);
        let index = BlockHashIndex::build(&rope, 256);
        assert!(index.len() > 10);
        assert_eq!(index.blocks.last().unwrap().end_byte, 10_000);
    }
}
