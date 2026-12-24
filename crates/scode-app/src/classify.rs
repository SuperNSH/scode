//! Universal resource router (`docs/ARCHITECTURE-EXTENSIONS.md` §4):
//! decides what a file is from a bounded header read, before any
//! viewer, service or document read touches its bytes.
//!
//! Rules (magic first; a file extension never decides anything):
//! 1. `%PDF-` within the first 1 KiB, leading the file or in a header
//!    that is not clean text → [`ResourceKind::Pdf`].
//! 2. `PK\x03\x04` / `PK\x05\x06` / `PK\x07\x08` → [`ResourceKind::Archive`].
//! 3. A header `imagesize` recognises (and that is not clean text) →
//!    [`ResourceKind::StandardRaster`] when PNG/JPEG/WebP/GIF/ICO/BMP
//!    within [`MAX_STANDARD_RASTER_PIXELS`] and
//!    [`MAX_STANDARD_RASTER_BYTES`], else
//!    [`ResourceKind::OversizedOrExoticImage`].
//! 4. Text whose first markup element is `<svg` →
//!    [`ResourceKind::TextSource`] with `is_svg`.
//! 5. Text (UTF-8/16 BOM, or no NUL byte in the editor's binary
//!    sniff window; legacy single-byte encodings included) →
//!    [`ResourceKind::TextSource`].
//! 6. Otherwise [`ResourceKind::UnknownBinary`] with the first 8 bytes.
//!
//! [`classify_path`] opens `O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK`, checks
//! with `fstat` that the entry is a regular file and reads at most
//! [`CLASSIFY_MAX_READ`] bytes; it never reads a file body. `O_NONBLOCK` is a no-op on a
//! regular file and keeps `open(2)` from parking on a named pipe with no writer; the pipe is
//! then refused as not a regular file like every other special file.

use crate::{App, ProjectHandle, resolve_inside};
use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Largest header [`classify_path`] ever reads from a file.
pub const CLASSIFY_MAX_READ: usize = 64 * 1024;
/// Pixel count above which a standard raster is handed to `scode-img`.
pub const MAX_STANDARD_RASTER_PIXELS: u64 = 24_000_000;
/// On-disk size above which a standard raster is handed to `scode-img`.
pub const MAX_STANDARD_RASTER_BYTES: u64 = 64 * 1024 * 1024;
const PDF_SCAN_BYTES: usize = 1024;

/// Container format of a recognised archive.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum ArchiveFormat {
    /// ZIP (PKWARE) container.
    Zip,
}

/// Why an image is not shown by the in-app image viewer.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum OversizeReason {
    /// More than [`MAX_STANDARD_RASTER_PIXELS`] pixels.
    Pixels,
    /// More than [`MAX_STANDARD_RASTER_BYTES`] on disk.
    Bytes,
    /// A format the in-app viewer does not decode.
    Exotic,
    /// Dimensions not within the first 64 KiB head (a standard or exotic format).
    UnknownDimensions,
}

/// Image container as read from the header.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum ImageFormat {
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
    /// AVIF (reserved; not produced by the current header reader).
    Avif,
    /// Camera raw (reserved; not produced by the current header reader).
    Raw,
    /// Any other format `imagesize` names.
    Other(String),
}

/// What a resource is, as a UI-ready DTO.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum ResourceKind {
    /// Decoded as text into an `EditorDocument`; SVGs offer a preview.
    TextSource {
        /// The first markup element is `<svg`.
        is_svg: bool,
    },
    /// PNG/JPEG/WebP/GIF/ICO/BMP within both standard limits.
    StandardRaster {
        /// Pixel width from the header.
        width: u32,
        /// Pixel height from the header.
        height: u32,
        /// On-disk size.
        bytes: u64,
        /// Container.
        format: ImageFormat,
    },
    /// Over 24 MP / 64 MiB, or a format only `scode-img` tiles.
    OversizedOrExoticImage {
        /// Pixel width, `None` when the header did not fit in the head.
        width: Option<u32>,
        /// Pixel height, `None` when the header did not fit in the head.
        height: Option<u32>,
        /// On-disk size.
        bytes: u64,
        /// Container.
        format: ImageFormat,
        /// Why it is not standard.
        reason: OversizeReason,
    },
    /// `%PDF-` document.
    Pdf {
        /// On-disk size.
        bytes: u64,
    },
    /// Container archive.
    Archive {
        /// On-disk size.
        bytes: u64,
        /// Container.
        format: ArchiveFormat,
    },
    /// Nothing above matched; carries the first 8 bytes for an info card.
    UnknownBinary {
        /// On-disk size.
        bytes: u64,
        /// First 8 bytes, zero-padded.
        magic: [u8; 8],
    },
}

impl ResourceKind {
    /// The serde externally-tagged variant name, reused as the stable
    /// `classified:<tag>` token in `E_UNSUPPORTED` details.
    #[must_use]
    pub fn tag(&self) -> &'static str {
        match self {
            Self::TextSource { .. } => "TextSource",
            Self::StandardRaster { .. } => "StandardRaster",
            Self::OversizedOrExoticImage { .. } => "OversizedOrExoticImage",
            Self::Pdf { .. } => "Pdf",
            Self::Archive { .. } => "Archive",
            Self::UnknownBinary { .. } => "UnknownBinary",
        }
    }

    /// Short human description for an open refusal.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::TextSource { is_svg } => {
                if *is_svg {
                    "SVG image".to_string()
                } else {
                    "text".to_string()
                }
            }
            Self::StandardRaster {
                width,
                height,
                format,
                ..
            }
            | Self::OversizedOrExoticImage {
                width: Some(width),
                height: Some(height),
                format,
                ..
            } => format!("{format:?} image {width}×{height}"),
            Self::OversizedOrExoticImage {
                format,
                reason: OversizeReason::UnknownDimensions,
                ..
            } => format!("{format:?} image, dimensions not in the first 64 KiB"),
            Self::OversizedOrExoticImage { format, .. } => format!("{format:?} image"),
            Self::Pdf { .. } => "PDF document".to_string(),
            Self::Archive { format, .. } => format!("{format:?} archive"),
            Self::UnknownBinary { .. } => "binary file".to_string(),
        }
    }
}

/// Result of classifying one path.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedResource {
    /// Absolute path that was classified.
    pub path: PathBuf,
    /// On-disk size in bytes (`fstat`).
    pub bytes: u64,
    /// What the header says the resource is.
    pub kind: ResourceKind,
    /// Header bytes actually read (≤ [`CLASSIFY_MAX_READ`]).
    pub head_bytes_read: usize,
}

fn io_error(path: &Path, op: &str, error: rustix::io::Errno) -> ScodeError {
    use rustix::io::Errno;
    let shown = format!("{op} {}: {error}", path.display());
    match error {
        Errno::NOENT | Errno::NOTDIR => ScodeError::new(
            ErrorCode::NotFound,
            format!("{op} {}: not found", path.display()),
        ),
        Errno::ACCESS | Errno::PERM => ScodeError::new(ErrorCode::Permission, shown),
        Errno::LOOP => ScodeError::new(
            ErrorCode::Unsupported,
            format!(
                "{op} {}: not a regular file (symbolic link)",
                path.display()
            ),
        ),
        _ => ScodeError::new(ErrorCode::Io, shown),
    }
}

fn read_head(path: &Path) -> ScodeResult<(Vec<u8>, u64)> {
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|e| io_error(path, "classify (open)", e))?;
    let stat = fstat(&fd).map_err(|e| io_error(path, "classify (fstat)", e))?;
    if !FileType::from_raw_mode(stat.st_mode).is_file() {
        return Err(ScodeError::new(
            ErrorCode::Unsupported,
            format!("classify {}: not a regular file", path.display()),
        ));
    }
    let total = u64::try_from(stat.st_size).unwrap_or(0);
    let want = usize::try_from(total.min(CLASSIFY_MAX_READ as u64)).unwrap_or(CLASSIFY_MAX_READ);
    let mut head = vec![0u8; want];
    let mut filled = 0usize;
    while filled < want {
        match rustix::io::read(&fd, &mut head[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(io_error(path, "classify (read)", e)),
        }
    }
    head.truncate(filled);
    Ok((head, total))
}

/// Classifies the file at `path` from at most [`CLASSIFY_MAX_READ`]
/// header bytes. Never follows symlinks (`E_UNSUPPORTED`), refuses
/// anything but a regular file (`E_UNSUPPORTED`, a named pipe without blocking), reports a
/// missing path as `E_NOT_FOUND` and an unreadable one as `E_PERMISSION`.
pub fn classify_path(path: &Path) -> ScodeResult<ClassifiedResource> {
    classify_open(path, read_head)
}

/// [`classify_path`] with the header read injected: `open` returns the
/// head bytes and the total length it observed for `path`.
pub fn classify_open(
    path: &Path,
    open: impl FnOnce(&Path) -> ScodeResult<(Vec<u8>, u64)>,
) -> ScodeResult<ClassifiedResource> {
    let (head, total_len) = open(path)?;
    let kind = classify_bytes(&head, total_len);
    Ok(ClassifiedResource {
        path: path.to_path_buf(),
        bytes: total_len,
        kind,
        head_bytes_read: head.len(),
    })
}

impl App {
    /// Classifies the file at `path` (relative to or inside `project`)
    /// from at most [`CLASSIFY_MAX_READ`] header bytes without opening
    /// a document or spawning anything. See [`classify_path`] for the
    /// error codes.
    pub fn classify(&self, project: ProjectHandle, path: &Path) -> ScodeResult<ClassifiedResource> {
        let resolved = {
            let state = self.state.lock();
            resolve_inside(&crate::project::project_root(&state, project)?, path)?
        };
        classify_path(&resolved)
    }
}

/// Pure classification of a header (`head`) of a resource of
/// `total_len` bytes, applying the module rules in order.
#[must_use]
pub fn classify_bytes(head: &[u8], total_len: u64) -> ResourceKind {
    if is_pdf(head) {
        return ResourceKind::Pdf { bytes: total_len };
    }
    if is_zip(head) {
        return ResourceKind::Archive {
            bytes: total_len,
            format: ArchiveFormat::Zip,
        };
    }
    let text = text_of(head);
    if let Some(image) = detect_image(head)
        && (text.is_none() || image.format_is_strong())
    {
        return image.into_kind(total_len);
    }
    if let Some(text) = text {
        return ResourceKind::TextSource {
            is_svg: is_svg(text),
        };
    }
    let mut magic = [0u8; 8];
    let n = head.len().min(8);
    magic[..n].copy_from_slice(&head[..n]);
    ResourceKind::UnknownBinary {
        bytes: total_len,
        magic,
    }
}

fn is_pdf(head: &[u8]) -> bool {
    let scan = &head[..head.len().min(PDF_SCAN_BYTES)];
    if !scan.windows(5).any(|w| w == b"%PDF-") {
        return false;
    }
    // The marker leads the file (optionally after whitespace), or the
    // header is not clean text: a source file merely mentioning
    // `%PDF-` is text.
    let first = scan
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(0);
    let leads = scan[first..].starts_with(b"%PDF-");
    leads || std::str::from_utf8(head).is_err() || head.contains(&0)
}

fn is_zip(head: &[u8]) -> bool {
    head.starts_with(b"PK\x03\x04")
        || head.starts_with(b"PK\x05\x06")
        || head.starts_with(b"PK\x07\x08")
}

struct ImageHeader {
    format: ImageFormat,
    width: Option<u32>,
    height: Option<u32>,
}

impl ImageHeader {
    fn format_is_strong(&self) -> bool {
        matches!(
            self.format,
            ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::WebP
                | ImageFormat::Gif
                | ImageFormat::Ico
                | ImageFormat::Tiff
                | ImageFormat::Psd
                | ImageFormat::Exr
                | ImageFormat::Heic
        )
    }

    fn into_kind(self, total_len: u64) -> ResourceKind {
        let ImageHeader {
            format,
            width,
            height,
        } = self;
        let standard = matches!(
            format,
            ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::WebP
                | ImageFormat::Gif
                | ImageFormat::Ico
                | ImageFormat::Bmp
        );
        let (Some(w), Some(h)) = (width, height) else {
            return ResourceKind::OversizedOrExoticImage {
                width,
                height,
                bytes: total_len,
                format,
                reason: OversizeReason::UnknownDimensions,
            };
        };
        let pixels = u64::from(w) * u64::from(h);
        if !standard {
            return ResourceKind::OversizedOrExoticImage {
                width,
                height,
                bytes: total_len,
                format,
                reason: OversizeReason::Exotic,
            };
        }
        if pixels > MAX_STANDARD_RASTER_PIXELS {
            return ResourceKind::OversizedOrExoticImage {
                width,
                height,
                bytes: total_len,
                format,
                reason: OversizeReason::Pixels,
            };
        }
        if total_len > MAX_STANDARD_RASTER_BYTES {
            return ResourceKind::OversizedOrExoticImage {
                width,
                height,
                bytes: total_len,
                format,
                reason: OversizeReason::Bytes,
            };
        }
        ResourceKind::StandardRaster {
            width: w,
            height: h,
            bytes: total_len,
            format,
        }
    }
}

fn detect_image(head: &[u8]) -> Option<ImageHeader> {
    let image_type = imagesize::image_type(head).ok()?;
    let format = match image_type {
        imagesize::ImageType::Png => ImageFormat::Png,
        imagesize::ImageType::Jpeg => ImageFormat::Jpeg,
        imagesize::ImageType::Webp => ImageFormat::WebP,
        imagesize::ImageType::Gif => ImageFormat::Gif,
        imagesize::ImageType::Ico => ImageFormat::Ico,
        imagesize::ImageType::Bmp => ImageFormat::Bmp,
        imagesize::ImageType::Tiff => ImageFormat::Tiff,
        imagesize::ImageType::Psd => ImageFormat::Psd,
        imagesize::ImageType::Exr => ImageFormat::Exr,
        imagesize::ImageType::Heif(_) => ImageFormat::Heic,
        other => ImageFormat::Other(format!("{other:?}")),
    };
    let size = imagesize::blob_size(head).ok();
    Some(ImageHeader {
        format,
        width: size
            .and_then(|s| u32::try_from(s.width).ok())
            .filter(|w| *w > 0),
        height: size
            .and_then(|s| u32::try_from(s.height).ok())
            .filter(|h| *h > 0),
    })
}

fn text_of(head: &[u8]) -> Option<&str> {
    if crate::gaps::is_binary_bytes(head) {
        return None;
    }
    Some(valid_utf8_prefix(head).unwrap_or(""))
}

fn valid_utf8_prefix(head: &[u8]) -> Option<&str> {
    let mut trim = 0usize;
    loop {
        if let Ok(text) = std::str::from_utf8(&head[..head.len() - trim]) {
            return Some(text);
        }
        if trim == 3 {
            return None;
        }
        trim += 1;
    }
}

fn is_svg(text: &str) -> bool {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        if rest.starts_with("<?") {
            let Some(end) = rest.find("?>") else {
                return false;
            };
            rest = &rest[end + 2..];
        } else if rest.starts_with("<!--") {
            let Some(end) = rest.find("-->") else {
                return false;
            };
            rest = &rest[end + 3..];
        } else if rest.starts_with("<!DOCTYPE") || rest.starts_with("<!doctype") {
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = &rest[end + 1..];
        } else {
            let bytes = rest.as_bytes();
            return bytes
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"<svg"))
                && bytes[4..]
                    .first()
                    .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
        }
    }
}

/// The `E_UNSUPPORTED` a non-text open returns: its detail starts with
/// the stable `classified:<tag>` token.
pub(crate) fn refusal(path: &Path, kind: &ResourceKind) -> ScodeError {
    ScodeError::new(
        ErrorCode::Unsupported,
        format!(
            "{} is a {}, not a text document",
            path.display(),
            kind.describe()
        ),
    )
    .with_detail(format!("classified:{}: {}", kind.tag(), kind.describe()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m2_pdf_marker_must_lead_or_the_header_must_be_binary() {
        for (bytes, pdf) in [
            (&b"%PDF-1.4\n1 0 obj\n"[..], true),
            (&b"\n \t%PDF-1.7\n"[..], true),
            (&b"junk before %PDF-1.4\n\x00\x01\xff"[..], true),
            (&b"junk %PDF-1.4 but all ascii text\n"[..], false),
            (
                &b"// docs: see %PDF- in the spec\nfn main() {}\n"[..],
                false,
            ),
            (include_bytes!("project.rs"), false),
            (include_bytes!("classify.rs"), false),
            (include_bytes!("poll.rs"), false),
        ] {
            let kind = classify_bytes(bytes, bytes.len() as u64);
            assert_eq!(
                matches!(kind, ResourceKind::Pdf { .. }),
                pdf,
                "{kind:?} for {:?}",
                String::from_utf8_lossy(&bytes[..bytes.len().min(40)])
            );
        }
    }

    #[test]
    fn tag_matches_serde_variant_name() {
        let kinds = [
            ResourceKind::TextSource { is_svg: false },
            ResourceKind::StandardRaster {
                width: 1,
                height: 1,
                bytes: 1,
                format: ImageFormat::Png,
            },
            ResourceKind::OversizedOrExoticImage {
                width: None,
                height: None,
                bytes: 1,
                format: ImageFormat::Tiff,
                reason: OversizeReason::UnknownDimensions,
            },
            ResourceKind::Pdf { bytes: 1 },
            ResourceKind::Archive {
                bytes: 1,
                format: ArchiveFormat::Zip,
            },
            ResourceKind::UnknownBinary {
                bytes: 1,
                magic: [0; 8],
            },
        ];
        for kind in kinds {
            let json = serde_json::to_string(&kind).expect("serde");
            let tag = json.split('"').nth(1).expect("variant name");
            assert_eq!(tag, kind.tag(), "{json}");
        }
    }

    #[test]
    fn svg_prefix_skipping() {
        assert!(is_svg("<svg xmlns=\"a\">"));
        assert!(is_svg("<?xml version=\"1.0\"?>\n<!-- c -->\n<svg>"));
        assert!(is_svg(
            "<?xml version=\"1.0\"?><!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"x\"><svg/>"
        ));
        assert!(is_svg("  <SVG viewBox=\"0 0 1 1\"></SVG>"));
        assert!(!is_svg("<html><svg/></html>"));
        assert!(!is_svg("<svgx/>"));
        assert!(!is_svg("<!-- unterminated"));
        assert!(!is_svg(""));
    }
}
