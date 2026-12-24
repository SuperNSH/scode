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
}

impl Info {
    /// `w * h * 4` when the dimensions are known.
    #[must_use]
    pub fn decoded_bytes(&self) -> Option<u64> {
        crate::memory::decoded_bytes(self.width?, self.height?)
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
    let mut tail = [0u8; 64];
    let tail_len = (len.min(64)) as usize;
    file.read_exact_at(&mut tail[..tail_len], len - tail_len as u64)
        .map_err(ScodeError::from)?;
    let tail = &tail[..tail_len];
    let short = |what: &str| {
        ScodeError::new(
            ErrorCode::Parse,
            format!("truncated {what}: the end of the file is missing"),
        )
    };
    match info.format {
        Format::Jpeg if !tail.windows(2).any(|w| w == [0xFF, 0xD9]) => {
            Err(short("JPEG (no EOI marker)"))
        }
        Format::Gif if tail.iter().rev().find(|b| !b.is_ascii_whitespace()) != Some(&0x3B) => {
            Err(short("GIF (no trailer)"))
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
        if marker == 0xE1 {
            return body.strip_prefix(b"Exif\0\0");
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
    let little = matches!(head.get(..4)?, [0x49, 0x49, 42, 0] | [0x4D, 0x4D, 0, 42]);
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

    fn tiff_with(orientation: Option<u16>) -> Vec<u8> {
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
        let mut out = b"II*\0".to_vec();
        out.extend_from_slice(&(ifd_offset as u32).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, ty, count, value) in &entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&0u32.to_le_bytes());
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
        assert_eq!(orientation_of(&tiff_with(Some(8)), Format::Tiff), Some(8));
        assert_eq!(orientation_of(&tiff_with(None), Format::Tiff), None);
        assert_eq!(inspect(&tiff_with(None), 143).unwrap().orientation, 1);
        assert_eq!(orientation_of(&jpeg, Format::Png), None);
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
    fn non_image_is_parse_error() {
        let error = inspect(b"hello world, this is text", 26).unwrap_err();
        assert_eq!(error.code, ErrorCode::Parse);
        assert!(error.message.starts_with("not an image"));
    }
}
