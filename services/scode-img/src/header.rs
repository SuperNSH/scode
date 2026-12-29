use std::fs::File;
use std::os::unix::fs::FileExt;

use imagesize::ImageType;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::Serialize;

use crate::memory::HEADER_MAX;

/// Largest dimension a header may claim (2^31-1); anything above exists only to wrap tile plans.
pub const MAX_DIMENSION: u32 = 2_147_483_647;

/// Container format as read from the header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Format {
    /// PNG.
    Png,
    /// JPEG / Exif.
    Jpeg,
    /// WebP (VP8, VP8L, VP8X).
    WebP,
    /// GIF87a / GIF89a.
    Gif,
    /// Windows icon.
    Ico,
    /// Windows / OS-2 bitmap.
    Bmp,
    /// Tagged image file format.
    Tiff,
    /// Photoshop document.
    Psd,
    /// OpenEXR.
    Exr,
    /// HEIF / HEIC.
    Heic,
    /// AVIF.
    Avif,
    /// Any other format `imagesize` names.
    Other,
}

impl Format {
    /// The serde variant name of `scode_app::classify::ImageFormat`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Png => "Png",
            Self::Jpeg => "Jpeg",
            Self::WebP => "WebP",
            Self::Gif => "Gif",
            Self::Ico => "Ico",
            Self::Bmp => "Bmp",
            Self::Tiff => "Tiff",
            Self::Psd => "Psd",
            Self::Exr => "Exr",
            Self::Heic => "Heic",
            Self::Avif => "Avif",
            Self::Other => "Other",
        }
    }

    /// Whether this service decodes the format.
    #[must_use]
    pub const fn decodable(self) -> bool {
        matches!(
            self,
            Self::Png | Self::Jpeg | Self::WebP | Self::Gif | Self::Ico | Self::Bmp | Self::Tiff
        )
    }

    /// Why the format is not decoded, when it is not.
    #[must_use]
    pub const fn undecodable_reason(self) -> Option<&'static str> {
        match self {
            Self::Heic | Self::Avif => Some("no permissive decoder"),
            Self::Psd => Some("no header-only PSD decoder"),
            Self::Exr | Self::Other => Some("no permissive decoder"),
            _ => None,
        }
    }

    /// The `image` crate decoder to use.
    #[must_use]
    pub const fn image_format(self) -> Option<image::ImageFormat> {
        Some(match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
            Self::WebP => image::ImageFormat::WebP,
            Self::Gif => image::ImageFormat::Gif,
            Self::Ico => image::ImageFormat::Ico,
            Self::Bmp => image::ImageFormat::Bmp,
            Self::Tiff => image::ImageFormat::Tiff,
            _ => return None,
        })
    }

    /// Whether a row-streaming decoder exists for reduced decodes over the cap.
    #[must_use]
    pub fn streams(self) -> bool {
        self == Self::Png
    }
}

/// What the IHDR of a PNG says beyond the dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PngHeader {
    /// Sample bit depth (1, 2, 4, 8 or 16).
    pub bit_depth: u8,
    /// Colour type (0 grey, 2 RGB, 3 palette, 4 grey+alpha, 6 RGBA).
    pub color_type: u8,
    /// Whether the samples arrive in Adam7 passes.
    pub interlaced: bool,
}

/// What the header says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Info {
    /// Pixel width from the header (`None` when the header did not fit in the head).
    pub width: Option<u32>,
    /// Pixel height from the header.
    pub height: Option<u32>,
    /// Container.
    pub format: Format,
    /// On-disk size (`fstat`).
    pub bytes: u64,
    /// EXIF orientation 1–8 (1 when absent or unreadable).
    pub orientation: u16,
    /// Whether tiles are the only way to look at the image (`w * h > 4 Mpx`).
    pub tile_mode: bool,
    /// The IHDR, for a PNG.
    pub png: Option<PngHeader>,
}

impl Info {
    /// Bytes a full decode is accounted at per pixel: 8 for a 16-bit PNG (a whole-frame decoder
    /// holds it as 16-bit RGBA before the RGBA8 result), 4 for everything else.
    #[must_use]
    pub fn bytes_per_pixel(&self) -> u32 {
        if self.png.is_some_and(|png| png.bit_depth == 16) {
            8
        } else {
            4
        }
    }

    /// `w * h * bytes_per_pixel` when the dimensions are known.
    #[must_use]
    pub fn decoded_bytes(&self) -> Option<u64> {
        crate::memory::accounted_bytes(self.width?, self.height?, self.bytes_per_pixel())
    }

    /// Whether a full decode is accounted within `cap` bytes.
    #[must_use]
    pub fn fits_cap(&self, cap: u64) -> bool {
        self.decoded_bytes().is_some_and(|bytes| bytes <= cap)
    }

    /// Dimensions as displayed (orientation 5–8 swaps width and height).
    #[must_use]
    pub fn oriented_size(&self) -> Option<(u32, u32)> {
        let (w, h) = (self.width?, self.height?);
        Some(if (5..=8).contains(&self.orientation) {
            (h, w)
        } else {
            (w, h)
        })
    }
}

/// Reads at most 64 KiB from the start of `file` without moving its cursor.
pub fn read_head(file: &File) -> ScodeResult<Vec<u8>> {
    let mut head = vec![0u8; HEADER_MAX];
    let mut filled = 0usize;
    while filled < head.len() {
        match file.read_at(&mut head[filled..], filled as u64) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(ScodeError::from(error)),
        }
    }
    head.truncate(filled);
    Ok(head)
}

/// Classifies a header of a file of `bytes` bytes; `E_PARSE` when it is not an image.
pub fn inspect(head: &[u8], bytes: u64) -> ScodeResult<Info> {
    let image_type = imagesize::image_type(head).map_err(|_| not_an_image(head))?;
    let format = match image_type {
        ImageType::Png => Format::Png,
        ImageType::Jpeg => Format::Jpeg,
        ImageType::Webp => Format::WebP,
        ImageType::Gif => Format::Gif,
        ImageType::Ico => Format::Ico,
        ImageType::Bmp => Format::Bmp,
        ImageType::Tiff => Format::Tiff,
        ImageType::Psd => Format::Psd,
        ImageType::Exr => Format::Exr,
        ImageType::Heif(imagesize::Compression::Av1) => Format::Avif,
        ImageType::Heif(_) => Format::Heic,
        _ => Format::Other,
    };
    let size = imagesize::blob_size(head).ok();
    let width = size
        .and_then(|s| u32::try_from(s.width).ok())
        .filter(|w| *w > 0);
    let height = size
        .and_then(|s| u32::try_from(s.height).ok())
        .filter(|h| *h > 0);
    // why: a dimension above 2^31-1 cannot be a real image; it only exists to make
    // tile plans and byte counts wrap.
    if width.is_some_and(|w| w > MAX_DIMENSION) || height.is_some_and(|h| h > MAX_DIMENSION) {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            "dimensions beyond 2^31-1",
        ));
    }
    let orientation = orientation_of(head, format).unwrap_or(1);
    let tile_mode = width
        .zip(height)
        .is_some_and(|(w, h)| u64::from(w) * u64::from(h) > crate::memory::TILE_MODE_PIXELS);
    Ok(Info {
        width,
        height,
        format,
        bytes,
        orientation,
        tile_mode,
        png: png_header(head, format),
    })
}

fn png_header(head: &[u8], format: Format) -> Option<PngHeader> {
    if format != Format::Png {
        return None;
    }
    let ihdr = png_chunk(head, b"IHDR")?;
    Some(PngHeader {
        bit_depth: *ihdr.get(8)?,
        color_type: *ihdr.get(9)?,
        interlaced: *ihdr.get(12)? == 1,
    })
}

/// Refuses a file whose container end is missing (`E_PARSE`); no-op for formats without such a marker.
pub fn check_complete(file: &File, info: &Info) -> ScodeResult<()> {
    let len = info.bytes;
    if len < 16 {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            "file is too short to hold an image",
        ));
    }
    let short = |what: &str| {
        ScodeError::new(
            ErrorCode::Parse,
            format!("truncated {what}: the end of the file is missing"),
        )
    };
    match info.format {
        Format::Jpeg => {
            if !jpeg_has_eoi(file, len)? {
                return Err(short("JPEG (no EOI marker)"));
            }
            Ok(())
        }
        Format::Gif => {
            let mut tail = [0u8; 64];
            let tail_len = (len.min(64)) as usize;
            file.read_exact_at(&mut tail[..tail_len], len - tail_len as u64)
                .map_err(ScodeError::from)?;
            let tail = &tail[..tail_len];
            if tail.iter().rev().find(|b| !b.is_ascii_whitespace()) != Some(&0x3B) {
                return Err(short("GIF (no trailer)"));
            }
            Ok(())
        }
        Format::WebP => {
            let mut header = [0u8; 8];
            file.read_exact_at(&mut header, 0)
                .map_err(ScodeError::from)?;
            let riff = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64 + 8;
            if riff > len {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    format!("truncated WebP: RIFF declares {riff} bytes, the file has {len}"),
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Bytes read per block while scanning a JPEG for its EOI marker.
const SCAN_BLOCK: usize = 256 * 1024;

/// Offset of the first `FF` in `bytes`, eight bytes at a time.
fn find_ff(bytes: &[u8]) -> Option<usize> {
    const LOW: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let (words, tail) = bytes.as_chunks::<8>();
    for (index, word) in words.iter().enumerate() {
        let word = u64::from_le_bytes(*word);
        let zeroes = word ^ !0;
        let hits = zeroes.wrapping_sub(LOW) & !zeroes & HIGH;
        if hits != 0 {
            return Some(index * 8 + (hits.trailing_zeros() / 8) as usize);
        }
    }
    tail.iter()
        .position(|&b| b == 0xFF)
        .map(|at| words.len() * 8 + at)
}

/// A sequential reader over `read_at` that never moves the file cursor.
struct Scan<'a> {
    file: &'a File,
    base: u64,
    buf: Vec<u8>,
    pos: usize,
    filled: usize,
}

impl Scan<'_> {
    fn byte(&mut self) -> ScodeResult<Option<u8>> {
        if self.pos == self.filled && !self.refill()? {
            return Ok(None);
        }
        let byte = self.buf[self.pos];
        self.pos += 1;
        Ok(Some(byte))
    }

    fn skip(&mut self, mut count: u64) {
        let available = (self.filled - self.pos) as u64;
        if count <= available {
            self.pos += count as usize;
            return;
        }
        count -= available;
        self.pos = self.filled;
        self.base += count;
    }

    fn refill(&mut self) -> ScodeResult<bool> {
        self.base += self.filled as u64;
        self.pos = 0;
        self.filled = 0;
        while self.filled < self.buf.len() {
            match self
                .file
                .read_at(&mut self.buf[self.filled..], self.base + self.filled as u64)
            {
                Ok(0) => break,
                Ok(n) => self.filled += n,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(ScodeError::from(error)),
            }
        }
        Ok(self.filled > 0)
    }

    /// The next marker code after any `FF` fill bytes; `None` at the end of the file.
    fn marker(&mut self) -> ScodeResult<Option<u8>> {
        match self.byte()? {
            None => return Ok(None),
            Some(0xFF) => {}
            Some(_) => {
                return Err(ScodeError::new(
                    ErrorCode::Parse,
                    "corrupt JPEG: a marker does not start with FF",
                ));
            }
        }
        loop {
            match self.byte()? {
                None => return Ok(None),
                Some(0xFF) => {}
                Some(marker) => return Ok(Some(marker)),
            }
        }
    }

    /// Runs over entropy-coded data (where `FF` is only followed by `00`, a restart marker or
    /// another `FF`) and returns the code of the next real marker; `None` at the end of the file.
    fn skip_entropy(&mut self) -> ScodeResult<Option<u8>> {
        loop {
            let rest = &self.buf[self.pos..self.filled];
            let Some(at) = find_ff(rest) else {
                self.pos = self.filled;
                if !self.refill()? {
                    return Ok(None);
                }
                continue;
            };
            self.pos += at + 1;
            match self.byte()? {
                None => return Ok(None),
                Some(0x00 | 0xD0..=0xD7) => {}
                Some(0xFF) => self.pos -= 1,
                Some(marker) => return Ok(Some(marker)),
            }
        }
    }
}

/// Whether the first image of a JPEG ends with an EOI marker: segments are walked from SOI, so
/// trailing bytes after the EOI (MPF previews, motion-photo video, padding) do not count as
/// truncation and an `FF D9` inside a segment does not count as the end.
fn jpeg_has_eoi(file: &File, len: u64) -> ScodeResult<bool> {
    let mut scan = Scan {
        file,
        base: 0,
        buf: vec![0; (len as usize).min(SCAN_BLOCK)],
        pos: 0,
        filled: 0,
    };
    if scan.byte()? != Some(0xFF) || scan.byte()? != Some(0xD8) {
        return Err(ScodeError::new(ErrorCode::Parse, "corrupt JPEG: no SOI"));
    }
    let mut pending = None;
    loop {
        let marker = match pending.take() {
            Some(marker) => marker,
            None => match scan.marker()? {
                Some(marker) => marker,
                None => return Ok(false),
            },
        };
        match marker {
            0xD9 => return Ok(true),
            0x01 | 0xD0..=0xD8 => continue,
            _ => {}
        }
        let (Some(high), Some(low)) = (scan.byte()?, scan.byte()?) else {
            return Ok(false);
        };
        let length = u16::from_be_bytes([high, low]);
        if length < 2 {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("corrupt JPEG: segment length {length}"),
            ));
        }
        scan.skip(u64::from(length - 2));
        if marker == 0xDA {
            pending = scan.skip_entropy()?;
        }
    }
}

fn not_an_image(head: &[u8]) -> ScodeError {
    let magic: Vec<String> = head.iter().take(8).map(|b| format!("{b:02x}")).collect();
    ScodeError::new(
        ErrorCode::Parse,
        format!("not an image (magic {})", magic.join(" ")),
    )
}

/// EXIF orientation from the container; `None` when it has none or the head ended before the chunk.
#[must_use]
pub fn orientation_of(head: &[u8], format: Format) -> Option<u16> {
    let exif = |chunk: &[u8]| {
        image::metadata::Orientation::from_exif_chunk(strip_exif_prefix(chunk))
            .map(|o| u16::from(o.to_exif()))
    };
    match format {
        Format::Jpeg => jpeg_app1_exif(head).and_then(exif),
        Format::Png => png_chunk(head, b"eXIf").and_then(exif),
        Format::WebP => webp_exif_chunk(head).and_then(exif),
        Format::Tiff => tiff_orientation(head),
        _ => None,
    }
}

fn strip_exif_prefix(mut chunk: &[u8]) -> &[u8] {
    if chunk.starts_with(b"Exif\0\0") {
        chunk = &chunk[6..];
    }
    chunk
}

fn u16be(bytes: &[u8]) -> Option<usize> {
    Some(usize::from(*bytes.first()?) << 8 | usize::from(*bytes.get(1)?))
}

fn jpeg_app1_exif(head: &[u8]) -> Option<&[u8]> {
    if !head.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut rest = &head[2..];
    while rest.len() >= 4 {
        if rest[0] != 0xFF {
            return None;
        }
        let marker = rest[1];
        if marker == 0xFF {
            rest = &rest[1..];
            continue;
        }
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            rest = &rest[2..];
            continue;
        }
        let len = u16be(&rest[2..4])?;
        let body = rest.get(4..4 + len.checked_sub(2)?)?;
        if let Some(exif) = body.strip_prefix(b"Exif\0\0")
            && marker == 0xE1
        {
            return Some(exif);
        }
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        rest = &rest[2 + len..];
    }
    None
}

fn png_chunk<'a>(head: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    if !head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut rest = &head[8..];
    while rest.len() >= 8 {
        let len = u32::from_be_bytes(rest[..4].try_into().ok()?) as usize;
        let body = rest.get(8..8 + len)?;
        if &rest[4..8] == kind {
            return Some(body);
        }
        rest = rest.get(8 + len + 4..)?;
    }
    None
}

fn webp_exif_chunk(head: &[u8]) -> Option<&[u8]> {
    if !head.starts_with(b"RIFF") || &head.get(8..12)? != b"WEBP" {
        return None;
    }
    let mut rest = &head[12..];
    let mut first = true;
    while rest.len() >= 8 {
        let kind = &rest[..4];
        let len = u32::from_le_bytes(rest[4..8].try_into().ok()?) as usize;
        let body = rest.get(8..8 + len)?;
        if first && kind != b"VP8X" {
            return None;
        }
        first = false;
        if kind == b"EXIF" {
            return Some(body);
        }
        rest = rest.get(8 + len + (len & 1)..)?;
    }
    None
}

fn tiff_orientation(head: &[u8]) -> Option<u16> {
    let little = match head.get(..4)? {
        [0x49, 0x49, 42, 0] => true,
        [0x4D, 0x4D, 0, 42] => false,
        _ => return None,
    };
    let u16at = |at: usize| -> Option<usize> {
        let b = head.get(at..at + 2)?;
        Some(if little {
            usize::from(b[0]) | usize::from(b[1]) << 8
        } else {
            usize::from(b[0]) << 8 | usize::from(b[1])
        })
    };
    let u32at = |at: usize| -> Option<usize> {
        let b = head.get(at..at + 4)?;
        Some(if little {
            usize::from(b[0])
                | usize::from(b[1]) << 8
                | usize::from(b[2]) << 16
                | usize::from(b[3]) << 24
        } else {
            usize::from(b[0]) << 24
                | usize::from(b[1]) << 16
                | usize::from(b[2]) << 8
                | usize::from(b[3])
        })
    };
    let ifd = u32at(4)?;
    let entries = u16at(ifd)?;
    for index in 0..entries.min(1024) {
        let entry = ifd + 2 + index * 12;
        if u16at(entry)? == 0x0112 {
            return (1..=8)
                .contains(&u16at(entry + 8)?)
                .then_some(u16at(entry + 8)? as u16);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn png_chunk_bytes(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = body.to_vec();
        out.extend_from_slice(&crc32(body));
        let mut chunk = (body.len() as u32).to_be_bytes().to_vec();
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(&out);
        chunk
    }

    fn crc32(bytes: &[u8]) -> [u8; 4] {
        let mut crc = !0u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & crc.wrapping_neg());
            }
        }
        (!crc).to_be_bytes()
    }

    fn exif_tiff(orientation: u16) -> Vec<u8> {
        let mut tiff = b"II*\0".to_vec();
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orientation.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff
    }

    #[test]
    fn png_bomb_header() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = 10_000u32.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&10_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        png.extend_from_slice(&png_chunk_bytes(b"IHDR", &ihdr));
        png.extend_from_slice(&png_chunk_bytes(b"IDAT", &[0]));
        let info = inspect(&png, 57).unwrap();
        assert_eq!(info.width, Some(10_000));
        assert_eq!(info.height, Some(10_000));
        assert_eq!(info.format, Format::Png);
        assert_eq!(info.decoded_bytes(), Some(400_000_000));
        assert!(info.tile_mode);
        assert_eq!(info.orientation, 1);
        assert_eq!(info.bytes, 57);
        assert_eq!(Format::Png.name(), "Png");
    }

    fn tiff_with(orientation: Option<u16>, big: bool) -> Vec<u8> {
        type Entry = (u16, u16, u32, u32);
        let mut entries: Vec<Entry> = vec![
            (256, 4, 1, 1),
            (257, 4, 1, 1),
            (258, 3, 3, 0),
            (259, 3, 1, 1),
            (262, 3, 1, 2),
            (273, 4, 1, 0),
            (277, 3, 1, 3),
            (278, 4, 1, 1),
            (279, 4, 1, 3),
        ];
        if let Some(orientation) = orientation {
            entries.push((274, 3, 1, u32::from(orientation)));
        }
        entries.sort_by_key(|e| e.0);
        let ifd_offset = 8usize;
        let ifd_len = 2 + 12 * entries.len() + 4;
        let extra_offset = ifd_offset + ifd_len;
        let pixel_offset = extra_offset + 6;
        for (tag, _, _, value) in &mut entries {
            match tag {
                258 => *value = extra_offset as u32,
                273 => *value = pixel_offset as u32,
                _ => {}
            }
        }
        let endian = |out: &mut Vec<u8>, value: u32, width: usize| {
            let bytes = if big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            };
            let start = if big { 4 - width } else { 0 };
            out.extend_from_slice(&bytes[start..start + width]);
        };
        let mut out = if big {
            b"MM\0*".to_vec()
        } else {
            b"II*\0".to_vec()
        };
        endian(&mut out, ifd_offset as u32, 4);
        endian(&mut out, entries.len() as u32, 2);
        for (tag, ty, count, value) in &entries {
            endian(&mut out, u32::from(*tag), 2);
            endian(&mut out, u32::from(*ty), 2);
            endian(&mut out, *count, 4);
            if *ty == 3 {
                // why: a SHORT value is left-justified in the 4-byte field whatever the byte order.
                endian(&mut out, *value, 2);
                endian(&mut out, 0, 2);
            } else {
                endian(&mut out, *value, 4);
            }
        }
        endian(&mut out, 0, 4);
        out.extend_from_slice(&[8, 0, 8, 0, 8, 0]);
        out.extend_from_slice(&[1, 2, 3]);
        out
    }

    #[test]
    fn exif_orientation_from_every_container() {
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend_from_slice(&exif_tiff(6));
        let mut jpeg = vec![0xFF, 0xD8];
        let len = (exif.len() + 2) as u16;
        jpeg.extend_from_slice(&[0xFF, 0xE1]);
        jpeg.extend_from_slice(&len.to_be_bytes());
        jpeg.extend_from_slice(&exif);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        assert_eq!(orientation_of(&jpeg, Format::Jpeg), Some(6));

        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&png_chunk_bytes(b"eXIf", &exif));
        assert_eq!(orientation_of(&png, Format::Png), Some(6));
        assert_eq!(strip_exif_prefix(&exif).len(), exif.len() - 6);

        let tiff = exif_tiff(8);
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBP");
        let mut vp8x = vec![0x08, 0, 0, 0];
        vp8x.extend_from_slice(&[9, 0, 0, 0, 0, 0]);
        let vp8x_len = vp8x.len() as u32;
        webp.extend_from_slice(b"VP8X");
        webp.extend_from_slice(&vp8x_len.to_le_bytes());
        webp.extend_from_slice(&vp8x);
        webp.extend_from_slice(b"EXIF");
        webp.extend_from_slice(&(tiff.len() as u32).to_le_bytes());
        webp.extend_from_slice(&tiff);
        assert_eq!(orientation_of(&webp, Format::WebP), Some(8));
        assert_eq!(
            orientation_of(&tiff_with(Some(8), false), Format::Tiff),
            Some(8)
        );
        assert_eq!(orientation_of(&tiff_with(None, false), Format::Tiff), None);
        assert_eq!(
            inspect(&tiff_with(None, false), 143).unwrap().orientation,
            1
        );
        assert_eq!(orientation_of(&jpeg, Format::Png), None);
    }

    fn app1(out: &mut Vec<u8>, body: &[u8]) {
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(body);
    }

    #[test]
    fn low_c_an_xmp_app1_before_the_exif_app1_does_not_hide_the_orientation() {
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend_from_slice(&exif_tiff(6));
        let mut jpeg = vec![0xFF, 0xD8];
        app1(
            &mut jpeg,
            b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>",
        );
        app1(&mut jpeg, &exif);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        assert_eq!(orientation_of(&jpeg, Format::Jpeg), Some(6));
    }

    #[test]
    fn low_d_big_endian_tiff_orientation_is_read() {
        assert_eq!(
            orientation_of(&tiff_with(Some(6), false), Format::Tiff),
            Some(6)
        );
        assert_eq!(
            orientation_of(&tiff_with(Some(6), true), Format::Tiff),
            Some(6)
        );
        assert_eq!(orientation_of(&tiff_with(None, true), Format::Tiff), None);
        assert_eq!(
            orientation_of(&tiff_with(Some(9), true), Format::Tiff),
            None
        );
    }

    fn png_header(depth: u8, color: u8, interlaced: u8) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = 120u32.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&60u32.to_be_bytes());
        ihdr.extend_from_slice(&[depth, color, 0, 0, interlaced]);
        png.extend_from_slice(&png_chunk_bytes(b"IHDR", &ihdr));
        png.extend_from_slice(&png_chunk_bytes(b"IDAT", &[0]));
        png
    }

    #[test]
    fn m24_16_bit_header_counts_eight_bytes() {
        let sixteen = inspect(&png_header(16, 6, 0), 57).unwrap();
        assert_eq!(sixteen.decoded_bytes(), Some(120 * 60 * 8));
        assert_eq!(
            inspect(&png_header(16, 0, 1), 57).unwrap().decoded_bytes(),
            Some(120 * 60 * 8)
        );
        assert_eq!(
            inspect(&png_header(8, 6, 0), 57).unwrap().decoded_bytes(),
            Some(120 * 60 * 4)
        );
    }

    fn jpeg_file(dir: &Path, name: &str, bytes: &[u8]) -> File {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        File::open(path).unwrap()
    }

    fn encoded_jpeg() -> Vec<u8> {
        let image = image::RgbImage::from_fn(64, 48, |x, _| image::Rgb([(x * 4) as u8, 0, 0]));
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
            .encode_image(&image)
            .unwrap();
        bytes
    }

    #[test]
    fn m25_jpeg_completeness_accepts_trailing_data_and_refuses_a_missing_eoi() {
        let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        let jpeg = encoded_jpeg();

        let mut trailing = jpeg.clone();
        trailing.extend_from_slice(&[0u8; 300]);
        trailing.extend_from_slice(&jpeg[..jpeg.len() / 2]);
        let file = jpeg_file(dir.path(), "trailing.jpg", &trailing);
        let info = inspect(&read_head(&file).unwrap(), trailing.len() as u64).unwrap();
        check_complete(&file, &info).unwrap();

        let mut with_thumbnail = vec![0xFF, 0xD8];
        let mut thumbnail = b"Exif\0\0MM\0*".to_vec();
        thumbnail.extend_from_slice(&jpeg[..jpeg.len() / 3]);
        thumbnail.extend_from_slice(&[0xFF, 0xD9]);
        app1(&mut with_thumbnail, &thumbnail);
        with_thumbnail.extend_from_slice(&jpeg[2..]);
        let file = jpeg_file(dir.path(), "thumbnail.jpg", &with_thumbnail);
        let info = inspect(&read_head(&file).unwrap(), with_thumbnail.len() as u64).unwrap();
        check_complete(&file, &info).unwrap();

        let cut = &jpeg[..jpeg.len() * 6 / 10];
        let file = jpeg_file(dir.path(), "cut.jpg", cut);
        let info = inspect(&read_head(&file).unwrap(), cut.len() as u64).unwrap();
        let error = check_complete(&file, &info).unwrap_err();
        assert_eq!(error.code, ErrorCode::Parse, "{error:?}");
        assert!(error.message.contains("truncated JPEG"), "{error:?}");
    }

    #[test]
    fn chunk_ending_at_the_head_edge_is_not_an_orientation() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&png_chunk_bytes(b"IHDR", &[0; 13]));
        png.extend_from_slice(&5u32.to_be_bytes());
        png.extend_from_slice(b"zzZz");
        png.extend_from_slice(&[0; 5]);
        assert_eq!(orientation_of(&png, Format::Png), None);

        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBP");
        webp.extend_from_slice(b"VP8X");
        webp.extend_from_slice(&10u32.to_le_bytes());
        webp.extend_from_slice(&[0; 10]);
        webp.extend_from_slice(b"zzzz");
        webp.extend_from_slice(&3u32.to_le_bytes());
        webp.extend_from_slice(&[0; 3]);
        assert_eq!(orientation_of(&webp, Format::WebP), None);
    }

    #[test]
    fn find_ff_sees_every_offset() {
        for at in 0..24 {
            let mut bytes = vec![0u8; 24];
            bytes[at] = 0xFF;
            assert_eq!(find_ff(&bytes), Some(at));
            assert_eq!(find_ff(&bytes[..at + 1]), Some(at));
        }
        assert_eq!(find_ff(&[]), None);
        assert_eq!(find_ff(&[0; 19]), None);
        let mut two = vec![0u8; 16];
        two[3] = 0xFF;
        two[9] = 0xFF;
        assert_eq!(find_ff(&two), Some(3));
    }

    #[test]
    fn non_image_is_parse_error() {
        let error = inspect(b"hello world, this is text", 26).unwrap_err();
        assert_eq!(error.code, ErrorCode::Parse);
        assert!(error.message.starts_with("not an image"));
    }
}
