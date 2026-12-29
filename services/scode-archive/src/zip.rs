//! ZIP central-directory reader and bounded entry reader, adapted from OwlCommander
//! `app/crates/owl-bridge/src/archive.rs` (MIT, (c) 2026 OwlCommander contributors;
//! see `THIRD_PARTY_NOTICES.md`).
//!
//! What was kept from the original: the EOCD search in the tail of the file, the hand-parsed
//! central directory, the local-header check before an entry read, methods 0 and 8 only, and
//! the bounded `take`-style entry read. What changed: the source is a [`ReadAt`] (a sparse
//! `pread`-style accessor over the fd, never a whole-file read), every field is range-checked
//! against typed caps ([`crate::caps`]), ZIP64 / encryption / other methods are typed
//! `E_UNSUPPORTED`, names honour the UTF-8 flag (CP437 otherwise), the data descriptor case
//! is explicit, deflate goes through `miniz_oxide` with output accounting against a per-open
//! budget, an entry's inflate position is kept across sequential reads ([`Cache`]), and the
//! declared size and CRC-32 are verified against what was produced.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};
use scode_proto::{ScodeError, ScodeResult};

use crate::caps::{self, unsupported};

const EOCD_SIG: &[u8; 4] = b"PK\x05\x06";
const CD_SIG: &[u8; 4] = b"PK\x01\x02";
const LFH_SIG: &[u8; 4] = b"PK\x03\x04";
const ZIP64_LOCATOR_SIG: &[u8; 4] = b"PK\x06\x07";
const FLAG_ENCRYPTED: u16 = 0x0001;
const FLAG_DATA_DESCRIPTOR: u16 = 0x0008;
const FLAG_UTF8: u16 = 0x0800;
const METHOD_STORE: u16 = 0;
const METHOD_DEFLATE: u16 = 8;
const EXTRA_ZIP64: u16 = 0x0001;
const CD_FIXED: usize = 46;
const LFH_FIXED: usize = 30;

/// Sparse reader over the document: `len()` plus positional reads that fill the whole buffer
/// or fail. Implemented for [`File`] (fd 0) and for byte slices (tests).
pub trait ReadAt {
    /// Document length in bytes.
    fn len(&self) -> u64;
    /// Reads exactly `buf.len()` bytes at `offset`.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
    /// Whether the document is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl ReadAt for File {
    fn len(&self) -> u64 {
        self.metadata().map(|meta| meta.len()).unwrap_or(0)
    }

    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match self.read_at(buf, offset) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

impl ReadAt for [u8] {
    fn len(&self) -> u64 {
        self.len() as u64
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let start = usize::try_from(offset).map_err(|_| io::ErrorKind::UnexpectedEof)?;
        let end = start
            .checked_add(buf.len())
            .filter(|end| *end <= self.len())
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(&self[start..end]);
        Ok(())
    }
}

/// One central-directory entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Canonical path: decoded, backslashes turned into `/`, empty and `.` segments dropped,
    /// no trailing `/` (see [`crate::listing::canonical`]).
    pub name: String,
    /// Raw name bytes as stored (compared against the local header).
    pub raw_name: Vec<u8>,
    /// Name ends with `/`.
    pub is_dir: bool,
    /// Compression method (0 store, 8 deflate; anything else is listed but not readable).
    pub method: u16,
    /// General-purpose flags.
    pub flags: u16,
    /// Compressed size in bytes (central directory).
    pub compressed: u64,
    /// Declared decompressed size in bytes (central directory).
    pub size: u64,
    /// Declared CRC-32 of the decompressed bytes.
    pub crc32: u32,
    /// Modification time as unix seconds (`None` when the DOS fields are zero or invalid).
    pub mtime: Option<i64>,
    /// Offset of the local file header.
    pub local_offset: u64,
}

impl Entry {
    /// Whether the entry carries the encryption flag.
    #[must_use]
    pub const fn encrypted(&self) -> bool {
        self.flags & FLAG_ENCRYPTED != 0
    }

    /// Whether the entry was written with a trailing data descriptor.
    #[must_use]
    pub const fn has_data_descriptor(&self) -> bool {
        self.flags & FLAG_DATA_DESCRIPTOR != 0
    }

    /// Whether the method is one this service can read.
    #[must_use]
    pub const fn readable_method(&self) -> bool {
        matches!(self.method, METHOD_STORE | METHOD_DEFLATE)
    }
}

/// Parsed archive: the central directory, the comment and the byte accounting of the parse.
#[derive(Debug, Default)]
pub struct Archive {
    /// Entries in central-directory order.
    pub entries: Vec<Entry>,
    /// Archive comment (`None` when empty).
    pub comment: Option<String>,
    /// Document length.
    pub len: u64,
    /// Bytes read from the document while parsing.
    pub open_bytes_read: u64,
}

/// Output produced by one [`read_entry`].
#[derive(Debug, PartialEq, Eq)]
pub struct EntryRead {
    /// The requested byte range (possibly shorter at end of entry).
    pub bytes: Vec<u8>,
    /// Declared size of the entry.
    pub total: u64,
    /// Start offset of `bytes` within the entry.
    pub offset: u64,
    /// Whether the read stopped at (or started beyond) the end of the entry.
    pub eof: bool,
}

fn io_error(error: io::Error) -> scode_proto::ScodeError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        caps::parse("archive ends inside a structure", error.to_string())
    } else {
        ScodeError::from(error)
    }
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Parses the central directory of the document behind `io`.
///
/// Errors: `E_PARSE` for non-ZIP bytes, a missing or out-of-range EOCD, a truncated or
/// inconsistent central directory; `E_UNSUPPORTED` for ZIP64, multi-disk archives and
/// archives past the size cap.
pub fn read_directory(io: &(impl ReadAt + ?Sized)) -> ScodeResult<Archive> {
    let len = io.len();
    if len > caps::MAX_ARCHIVE {
        return Err(unsupported(
            "archive too large",
            format!("{len} > {}", caps::MAX_ARCHIVE),
        ));
    }
    if len < caps::EOCD_LEN {
        return Err(caps::parse(
            "not a ZIP archive",
            format!("{len} bytes < {}", caps::EOCD_LEN),
        ));
    }
    let tail_len = len.min(caps::EOCD_WINDOW);
    let tail_start = len - tail_len;
    let mut tail = vec![0u8; tail_len as usize];
    io.read_exact_at(&mut tail, tail_start).map_err(io_error)?;

    let eocd_pos = (0..tail_len - caps::EOCD_LEN + 1)
        .rev()
        .map(|i| i as usize)
        .find(|&i| &tail[i..i + 4] == EOCD_SIG)
        .ok_or_else(|| {
            caps::parse(
                "ZIP End-of-Central-Directory signature not found",
                format!("searched the last {tail_len} of {len} bytes"),
            )
        })?;
    let eocd = &tail[eocd_pos..eocd_pos + 22];
    if eocd_pos >= 20 && &tail[eocd_pos - 20..eocd_pos - 16] == ZIP64_LOCATOR_SIG {
        return Err(unsupported(
            "ZIP64 archive",
            format!("ZIP64 locator at {}", tail_start + eocd_pos as u64 - 20),
        ));
    }
    let disk = le16(eocd, 4);
    let cd_disk = le16(eocd, 6);
    let entries_on_disk = le16(eocd, 8);
    let entries_total = le16(eocd, 10);
    let cd_size = le32(eocd, 12);
    let cd_off = le32(eocd, 16);
    let comment_len = le16(eocd, 20) as usize;
    if disk != 0 || cd_disk != 0 {
        return Err(unsupported(
            "multi-disk archive",
            format!("disk {disk}, central directory on disk {cd_disk}"),
        ));
    }
    if entries_total == 0xFFFF
        || entries_on_disk == 0xFFFF
        || cd_size == 0xFFFF_FFFF
        || cd_off == 0xFFFF_FFFF
    {
        return Err(unsupported(
            "ZIP64 archive",
            format!(
                "entries {entries_total}, cd_size {cd_size}, cd_offset {cd_off} (0xFFFF/0xFFFFFFFF markers)"
            ),
        ));
    }
    if comment_len > caps::MAX_COMMENT {
        return Err(unsupported(
            "archive comment too long",
            format!("{comment_len} > {}", caps::MAX_COMMENT),
        ));
    }
    let comment_end = eocd_pos + 22 + comment_len;
    if comment_end > tail.len() {
        return Err(caps::parse(
            "archive comment runs past the end of the file",
            format!(
                "comment {comment_len} bytes, {} available",
                tail.len() - eocd_pos - 22
            ),
        ));
    }
    let cd_off = cd_off as u64;
    let cd_size = cd_size as u64;
    if cd_off
        .checked_add(cd_size)
        .is_none_or(|end| end > tail_start + eocd_pos as u64)
    {
        return Err(caps::parse(
            "central directory offset out of range",
            format!(
                "offset {cd_off} + size {cd_size} > {}",
                tail_start + eocd_pos as u64
            ),
        ));
    }
    let mut cd = vec![0u8; cd_size as usize];
    io.read_exact_at(&mut cd, cd_off).map_err(io_error)?;

    let mut entries = Vec::with_capacity(usize::from(entries_total));
    let mut pos = 0usize;
    while pos < cd.len() {
        if entries.len() >= caps::MAX_ENTRIES {
            return Err(unsupported(
                "too many entries",
                format!("{} > {}", entries.len() + 1, caps::MAX_ENTRIES),
            ));
        }
        if pos + CD_FIXED > cd.len() {
            return Err(caps::parse(
                "central directory truncated",
                format!(
                    "record at {pos} needs {CD_FIXED} bytes, {} remain",
                    cd.len() - pos
                ),
            ));
        }
        if &cd[pos..pos + 4] != CD_SIG {
            return Err(caps::parse(
                "central directory signature mismatch",
                format!("expected PK\\x01\\x02 at {}", cd_off + pos as u64),
            ));
        }
        let nlen = le16(&cd, pos + 28) as usize;
        let elen = le16(&cd, pos + 30) as usize;
        let clen = le16(&cd, pos + 32) as usize;
        let end = pos + CD_FIXED + nlen + elen + clen;
        if end > cd.len() {
            return Err(caps::parse(
                "central directory truncated",
                format!(
                    "record at {} needs {nlen}+{elen}+{clen} variable bytes, {} remain",
                    cd_off + pos as u64,
                    cd.len() - pos - CD_FIXED
                ),
            ));
        }
        if nlen > caps::MAX_NAME {
            return Err(unsupported(
                "entry name too long",
                format!("{nlen} > {}", caps::MAX_NAME),
            ));
        }
        let flags = le16(&cd, pos + 8);
        let raw_name = cd[pos + CD_FIXED..pos + CD_FIXED + nlen].to_vec();
        scan_extra(&cd[pos + CD_FIXED + nlen..pos + CD_FIXED + nlen + elen])?;
        let name = decode_name(&raw_name, flags & FLAG_UTF8 != 0).replace('\\', "/");
        let is_dir = name.ends_with('/');
        let name = crate::listing::canonical(&name);
        entries.push(Entry {
            name,
            raw_name,
            is_dir,
            method: le16(&cd, pos + 10),
            flags,
            compressed: le32(&cd, pos + 20) as u64,
            size: le32(&cd, pos + 24) as u64,
            crc32: le32(&cd, pos + 16),
            mtime: dos_to_unix(le16(&cd, pos + 12), le16(&cd, pos + 14)),
            local_offset: le32(&cd, pos + 42) as u64,
        });
        pos = end;
    }
    if entries.len() != entries_total as usize {
        return Err(caps::parse(
            "central directory truncated",
            format!(
                "EOCD announces {entries_total} entries, {} parsed",
                entries.len()
            ),
        ));
    }
    let comment_bytes = &tail[eocd_pos + 22..comment_end];
    let comment =
        (!comment_bytes.is_empty()).then(|| String::from_utf8_lossy(comment_bytes).into_owned());
    Ok(Archive {
        entries,
        comment,
        len,
        open_bytes_read: tail_len + cd_size,
    })
}

fn scan_extra(extra: &[u8]) -> ScodeResult<()> {
    let mut pos = 0;
    while pos + 4 <= extra.len() {
        let id = le16(extra, pos);
        let size = le16(extra, pos + 2) as usize;
        if id == EXTRA_ZIP64 {
            return Err(unsupported(
                "ZIP64 archive",
                format!("ZIP64 extended information extra field ({size} bytes)"),
            ));
        }
        pos += 4 + size;
    }
    Ok(())
}

fn decode_name(raw: &[u8], utf8: bool) -> String {
    if utf8 {
        return String::from_utf8_lossy(raw).into_owned();
    }
    raw.iter()
        .map(|&b| match b {
            0x20..=0x7e => b as char,
            0x80..=0xff => CP437_HIGH[(b - 0x80) as usize],
            _ => char::REPLACEMENT_CHARACTER,
        })
        .collect()
}

const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ',
    'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ',
    'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕',
    '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦',
    '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐',
    '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±',
    '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

fn dos_to_unix(time: u16, date: u16) -> Option<i64> {
    if time == 0 && date == 0 {
        return None;
    }
    let year = i64::from((date >> 9) & 0x7f) + 1980;
    let month = i64::from((date >> 5) & 0x0f);
    let day = i64::from(date & 0x1f);
    let hour = i64::from(time >> 11);
    let minute = i64::from((time >> 5) & 0x3f);
    let second = i64::from(time & 0x1f) * 2;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Byte accounting shared by every `read` of one `open`.
#[derive(Debug, Default)]
pub struct Budget {
    /// Bytes produced by inflation so far.
    pub produced: u64,
}

impl Budget {
    fn charge(&mut self, bytes: u64) -> ScodeResult<()> {
        self.produced += bytes;
        if self.produced > caps::MAX_TOTAL_DECOMPRESSED {
            return Err(unsupported(
                "decompression budget exhausted",
                format!(
                    "{} > {} bytes produced since open",
                    self.produced,
                    caps::MAX_TOTAL_DECOMPRESSED
                ),
            ));
        }
        Ok(())
    }
}

/// Range-reads one entry: decompresses (method 8) or copies (method 0) the bytes
/// `[offset, min(offset + len, size))` of the entry.
///
/// The same with a private cache: every call starts inflating from the first byte of the
/// entry. Sequential callers keep their position with [`read_entry_with`] instead.
pub fn read_entry(
    io: &(impl ReadAt + ?Sized),
    archive_len: u64,
    entry: &Entry,
    offset: u64,
    len: u64,
    budget: &mut Budget,
) -> ScodeResult<EntryRead> {
    read_entry_with(
        io,
        archive_len,
        entry,
        offset,
        len,
        budget,
        &mut Cache::default(),
    )
}

/// Inflater of the entry read last, kept across sequential reads of one `open`.
#[derive(Default)]
pub struct Cache {
    inflater: Option<Inflater>,
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("kept", &self.inflater.is_some())
            .finish()
    }
}

/// Refuses (typed): unsupported method, encrypted entries, declared sizes past the caps, a
/// local header that disagrees with the central directory, data that runs past the end of the
/// file and a deflate stream that ends before the declared size. Output is bounded by the
/// declared size and by the per-open budget, never by a compression ratio: a file of zeros is
/// legitimate. Verifies declared size (exactly) and CRC-32 whenever the whole entry was
/// inflated.
///
/// A read that continues where the previous read of the same entry stopped (or skips forward
/// from there) resumes the kept inflate position; any other read starts over.
pub fn read_entry_with(
    io: &(impl ReadAt + ?Sized),
    archive_len: u64,
    entry: &Entry,
    offset: u64,
    len: u64,
    budget: &mut Budget,
    cache: &mut Cache,
) -> ScodeResult<EntryRead> {
    let total = entry.size;
    if !entry.readable_method() {
        return Err(unsupported(
            "unsupported compression method",
            format!("method {} (only 0 and 8)", entry.method),
        ));
    }
    if entry.encrypted() {
        return Err(unsupported(
            "encrypted entry",
            format!("flags {:#06x} bit 0", entry.flags),
        ));
    }
    if total > caps::MAX_ENTRY_SIZE {
        return Err(unsupported(
            "entry too large",
            format!("{total} > {} bytes declared", caps::MAX_ENTRY_SIZE),
        ));
    }
    let data_start = local_data_start(io, archive_len, entry)?;
    let data_end = data_start
        .checked_add(entry.compressed)
        .filter(|end| *end <= archive_len);
    let Some(data_end) = data_end else {
        return Err(caps::parse(
            "entry data runs past the end of the archive",
            format!("{} + {} > {archive_len}", data_start, entry.compressed),
        ));
    };
    let end = offset.saturating_add(len).min(total);
    if offset >= total || end <= offset {
        return Ok(EntryRead {
            bytes: Vec::new(),
            total,
            offset,
            eof: true,
        });
    }
    let want = end - offset;
    let (bytes, eof) = match entry.method {
        METHOD_STORE => {
            if entry.compressed != total {
                return Err(caps::parse(
                    "stored entry size mismatch",
                    format!("compressed {} != size {total}", entry.compressed),
                ));
            }
            let mut bytes = vec![0u8; want as usize];
            io.read_exact_at(&mut bytes, data_start + offset)
                .map_err(io_error)?;
            if offset == 0 && end == total {
                let mut crc = Crc32::new();
                crc.update(&bytes);
                if crc.value() != entry.crc32 {
                    return Err(caps::parse(
                        "entry CRC-32 mismatch",
                        format!(
                            "{:#010x} computed, {:#010x} declared",
                            crc.value(),
                            entry.crc32
                        ),
                    ));
                }
            }
            (bytes, end >= total)
        }
        _ => {
            let result = match &mut cache.inflater {
                Some(inflater) if inflater.continues(entry, offset) => {
                    inflater.read(io, data_start, data_end, entry, offset, want, budget)
                }
                _ => {
                    let mut inflater = Inflater::new(entry);
                    let result =
                        inflater.read(io, data_start, data_end, entry, offset, want, budget);
                    cache.inflater = Some(inflater);
                    result
                }
            };
            match result {
                Ok((bytes, eof)) => (bytes, eof),
                Err(error) => {
                    cache.inflater = None;
                    return Err(error);
                }
            }
        }
    };
    let bytes_len = bytes.len() as u64;
    Ok(EntryRead {
        bytes,
        total,
        offset,
        eof: eof || offset + bytes_len >= total,
    })
}

fn local_data_start(
    io: &(impl ReadAt + ?Sized),
    archive_len: u64,
    entry: &Entry,
) -> ScodeResult<u64> {
    let header_end = entry
        .local_offset
        .checked_add(LFH_FIXED as u64)
        .filter(|end| *end <= archive_len)
        .ok_or_else(|| {
            caps::parse(
                "local header offset out of range",
                format!("{} + {LFH_FIXED} > {archive_len}", entry.local_offset),
            )
        })?;
    let mut lfh = [0u8; LFH_FIXED];
    io.read_exact_at(&mut lfh, entry.local_offset)
        .map_err(io_error)?;
    if &lfh[..4] != LFH_SIG {
        return Err(caps::parse(
            "invalid ZIP local file header",
            format!("expected PK\\x03\\x04 at {}", entry.local_offset),
        ));
    }
    let method = le16(&lfh, 8);
    if method != entry.method {
        return Err(caps::parse(
            "local header method differs from central directory",
            format!("local {method}, central {}", entry.method),
        ));
    }
    let nlen = le16(&lfh, 26) as u64;
    let elen = le16(&lfh, 28) as u64;
    let name_end = header_end + nlen;
    let data_start = name_end + elen;
    if data_start > archive_len {
        return Err(caps::parse(
            "local header runs past the end of the archive",
            format!("{data_start} > {archive_len}"),
        ));
    }
    let mut name = vec![0u8; nlen as usize];
    io.read_exact_at(&mut name, header_end).map_err(io_error)?;
    if name != entry.raw_name {
        return Err(caps::parse(
            "local header name differs from central directory",
            format!("{nlen} bytes at {header_end}"),
        ));
    }
    Ok(data_start)
}

/// One deflate stream in progress: the inflater, the input buffered from the document, the
/// bytes produced but not yet handed out, and the running CRC-32 over everything produced.
struct Inflater {
    identity: (u64, u64, u32),
    state: Box<InflateState>,
    input: Vec<u8>,
    in_pos: usize,
    in_len: usize,
    consumed: u64,
    produced: u64,
    returned: u64,
    spare: Vec<u8>,
    crc: Crc32,
    ended: bool,
}

impl Inflater {
    fn new(entry: &Entry) -> Self {
        Self {
            identity: (entry.local_offset, entry.size, entry.crc32),
            state: InflateState::new_boxed(DataFormat::Raw),
            input: vec![0u8; caps::CHUNK],
            in_pos: 0,
            in_len: 0,
            consumed: 0,
            produced: 0,
            returned: 0,
            spare: Vec::new(),
            crc: Crc32::new(),
            ended: false,
        }
    }

    /// Whether `offset` is at or after the end of the last range handed out for this entry.
    fn continues(&self, entry: &Entry, offset: u64) -> bool {
        self.identity == (entry.local_offset, entry.size, entry.crc32) && offset >= self.returned
    }

    /// The bytes `[offset, offset + want)` of the entry, skipping forward over what was not
    /// asked for; the second value is whether the stream ended.
    #[allow(clippy::too_many_arguments)]
    fn read(
        &mut self,
        io: &(impl ReadAt + ?Sized),
        data_start: u64,
        data_end: u64,
        entry: &Entry,
        offset: u64,
        want: u64,
        budget: &mut Budget,
    ) -> ScodeResult<(Vec<u8>, bool)> {
        let mut out: Vec<u8> = Vec::with_capacity(want.min(caps::CHUNK as u64) as usize);
        loop {
            if (out.len() as u64) >= want {
                break;
            }
            if self.returned < offset {
                if self.spare.is_empty() {
                    if !self.step(io, data_start, data_end, entry, offset + want, budget)? {
                        break;
                    }
                    continue;
                }
                let skip = (offset - self.returned).min(self.spare.len() as u64) as usize;
                self.spare.drain(..skip);
                self.returned += skip as u64;
                continue;
            }
            if self.spare.is_empty()
                && !self.step(io, data_start, data_end, entry, offset + want, budget)?
            {
                break;
            }
            let take = (want - out.len() as u64).min(self.spare.len() as u64) as usize;
            out.extend_from_slice(&self.spare[..take]);
            self.spare.drain(..take);
            self.returned += take as u64;
        }
        if !self.ended && (out.len() as u64) < want {
            return Err(caps::parse(
                "deflate stream ends before the declared size",
                format!(
                    "{} bytes in, {} of {} produced, {} of {} requested for {}",
                    self.consumed,
                    self.produced,
                    entry.size,
                    out.len(),
                    want,
                    entry.name
                ),
            ));
        }
        Ok((out, self.ended))
    }

    /// Inflates up to one chunk, and never past `limit`, into `spare`; `false` when the
    /// input ran out without progress.
    fn step(
        &mut self,
        io: &(impl ReadAt + ?Sized),
        data_start: u64,
        data_end: u64,
        entry: &Entry,
        limit: u64,
        budget: &mut Budget,
    ) -> ScodeResult<bool> {
        if self.in_pos == self.in_len {
            let left = data_end - data_start - self.consumed;
            if left == 0 {
                return Ok(false);
            }
            let n = left.min(caps::CHUNK as u64) as usize;
            io.read_exact_at(&mut self.input[..n], data_start + self.consumed)
                .map_err(io_error)?;
            self.in_len = n;
            self.in_pos = 0;
        }
        let mut chunk = [0u8; caps::CHUNK];
        let out_cap = limit.saturating_sub(self.produced).min(caps::CHUNK as u64) as usize;
        let result = inflate(
            &mut self.state,
            &self.input[self.in_pos..self.in_len],
            &mut chunk[..out_cap],
            MZFlush::None,
        );
        match result.status {
            Ok(MZStatus::StreamEnd) => self.ended = true,
            Ok(MZStatus::Ok) => {}
            status => {
                return Err(caps::parse(
                    "deflate stream error",
                    format!("{status:?} after {} bytes of {}", self.produced, entry.name),
                ));
            }
        }
        if result.bytes_consumed == 0 && result.bytes_written == 0 {
            return Ok(false);
        }
        self.in_pos += result.bytes_consumed;
        self.consumed += result.bytes_consumed as u64;
        budget.charge(result.bytes_written as u64)?;
        self.produced += result.bytes_written as u64;
        if self.produced > entry.size {
            return Err(caps::parse(
                "entry larger than declared",
                format!("inflated {} > {} bytes declared", self.produced, entry.size),
            ));
        }
        self.crc.update(&chunk[..result.bytes_written]);
        self.spare.extend_from_slice(&chunk[..result.bytes_written]);
        if self.ended {
            if self.produced != entry.size {
                return Err(caps::parse(
                    "entry size mismatch",
                    format!("inflated {}, {} declared", self.produced, entry.size),
                ));
            }
            if self.crc.value() != entry.crc32 {
                return Err(caps::parse(
                    "entry CRC-32 mismatch",
                    format!(
                        "{:#010x} computed, {:#010x} declared",
                        self.crc.value(),
                        entry.crc32
                    ),
                ));
            }
        }
        Ok(true)
    }
}

/// CRC-32 (IEEE 802.3, reflected), table-driven, for verifying inflated entries.
#[derive(Debug)]
struct Crc32 {
    value: u32,
}

impl Crc32 {
    const fn new() -> Self {
        Self { value: 0xFFFF_FFFF }
    }

    fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            let index = ((self.value ^ u32::from(b)) & 0xff) as usize;
            self.value = (self.value >> 8) ^ CRC_TABLE[index];
        }
    }

    const fn value(&self) -> u32 {
        self.value ^ 0xFFFF_FFFF
    }
}

static CRC_TABLE: [u32; 256] = build_crc_table();

const fn build_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}
