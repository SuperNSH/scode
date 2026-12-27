use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom};

use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, Rgba, RgbaImage};
use png::{BitDepth, ColorType, Transformations};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};

use crate::header::{Format, Info};
use crate::memory::Watchdog;

/// A decoded image held while the document is open.
#[derive(Clone, Debug)]
pub struct Decoded {
    /// Straight RGBA8, row-major, oriented.
    pub rgba: RgbaImage,
    /// Source pixels per pixel: 1 for a full decode, `k` for a reduced streaming decode.
    pub factor: u32,
}

fn reader(file: &File) -> ScodeResult<BufReader<File>> {
    let mut clone = file
        .try_clone()
        .map_err(|error| ScodeError::new(ErrorCode::Io, format!("document fd: {error}")))?;
    clone.seek(SeekFrom::Start(0)).map_err(ScodeError::from)?;
    Ok(BufReader::new(clone))
}

fn decode_error(error: image::ImageError, cap: u64) -> ScodeError {
    match error {
        image::ImageError::Limits(_) => crate::memory::cap_error("decoder allocation", cap),
        other => ScodeError::new(ErrorCode::Parse, format!("decode: {other}")),
    }
}

fn orientation_of(info: &Info) -> image::metadata::Orientation {
    u8::try_from(info.orientation)
        .ok()
        .and_then(image::metadata::Orientation::from_exif)
        .unwrap_or(image::metadata::Orientation::NoTransforms)
}

/// Whether `info` is a 16-bit PNG, which never goes through the `image` crate: its 16-bit
/// RGBA frame would be twice the bytes the header accounts.
fn needs_streaming(info: &Info) -> bool {
    info.png.is_some_and(|png| png.bit_depth == 16)
}

/// Whole-image decode of `info` (first frame), orientation applied, straight RGBA8. Nothing
/// over `cap` is decoded and the live allocation stays within the bytes `Info::decoded_bytes`
/// accounts (a 16-bit PNG is decoded row by row straight to 8 bits).
pub fn full(file: &File, info: &Info, cap: u64) -> ScodeResult<Decoded> {
    if !info.fits_cap(cap) {
        return Err(crate::memory::cap_error("image", cap));
    }
    if needs_streaming(info) {
        return stream_png(file, info, 1, cap);
    }
    let format = info
        .format
        .image_format()
        .ok_or_else(|| undecodable(info.format))?;
    crate::header::check_complete(file, info)?;
    let watchdog = Watchdog::with_cap(cap);
    let mut reader = ImageReader::with_format(reader(file)?, format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(cap);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|e| decode_error(e, cap))?;
    let (width, height) = decoder.dimensions();
    if info
        .width
        .zip(info.height)
        .is_some_and(|dims| dims != (width, height))
    {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("decoder dimensions {width}x{height} differ from the header"),
        ));
    }
    crate::memory::check_cap(width, height, cap)?;
    if decoder.total_bytes() > cap {
        return Err(crate::memory::cap_error("decoder buffer", cap));
    }
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| decode_error(e, cap))?;
    image.apply_orientation(orientation_of(info));
    let rgba = image.into_rgba8();
    watchdog.check()?;
    Ok(Decoded { rgba, factor: 1 })
}

/// PNG decode by the `png` crate straight to 8-bit RGBA, never holding 16-bit samples: row by
/// row, or whole frame for Adam7; reduced by an integer `factor` box filter to
/// `floor(w/k) × floor(h/k)` when `factor > 1`. Averaging is alpha-premultiplied; the output is
/// straight RGBA.
pub fn stream_png(file: &File, info: &Info, factor: u32, cap: u64) -> ScodeResult<Decoded> {
    if info.format != Format::Png {
        return Err(undecodable(info.format));
    }
    if factor == 0 {
        return Err(ScodeError::new(ErrorCode::Parse, "factor must be ≥ 1"));
    }
    let watchdog = Watchdog::with_cap(cap);
    let mut decoder = png::Decoder::new(reader(file)?);
    decoder.set_transformations(
        Transformations::EXPAND | Transformations::STRIP_16 | Transformations::ALPHA,
    );
    // why: `png::Limits` defaults to 64 MiB and `read_info` charges the row buffers against it.
    decoder.set_limits(crate::memory::png_limits(cap));
    let mut reader = decoder.read_info().map_err(|e| png_error(e, cap))?;
    let (width, height) = reader.info().size();
    if info
        .width
        .zip(info.height)
        .is_some_and(|dims| dims != (width, height))
    {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("decoder dimensions {width}x{height} differ from the header"),
        ));
    }
    let out_w = width / factor;
    let out_h = height / factor;
    let out_bytes = crate::memory::check_cap(out_w, out_h, cap)?;
    if out_bytes == 0 {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("{width}x{height} is empty at 1/{factor}"),
        ));
    }
    let sample = Sample::from_png(reader.output_color_type())?;
    let interlaced = reader.info().interlaced;
    let frame_bytes = crate::memory::decoded_bytes(width, height);
    if interlaced
        && !frame_bytes
            .and_then(|frame| frame.checked_add(out_bytes))
            .and_then(|bytes| bytes.checked_add(FRAME_HEADROOM))
            .is_some_and(|bytes| bytes <= cap)
    {
        return Err(interlaced_refusal(cap));
    }
    let line = reader
        .output_line_size(width)
        .ok_or(png::DecodingError::LimitsExceeded)
        .map_err(|e| png_error(e, cap))?;
    let mut out = if interlaced {
        let size = reader
            .output_buffer_size()
            .ok_or(png::DecodingError::LimitsExceeded)
            .map_err(|e| png_error(e, cap))?;
        let mut frame = vec![0u8; size];
        reader
            .next_frame(&mut frame)
            .map_err(|e| png_error(e, cap))?;
        if factor == 1 && sample.stride() == 4 {
            let taken = RgbaImage::from_raw(out_w, out_h, frame)
                .ok_or_else(|| ScodeError::internal("PNG frame size"))?;
            watchdog.check()?;
            taken
        } else {
            let mut out = RgbaImage::new(out_w, out_h);
            let mut rows = frame.chunks_exact(line);
            Reduction {
                sample,
                factor,
                width,
                out_w,
                out_h,
                out: &mut out,
                watchdog: &watchdog,
            }
            .run(|buf| {
                Ok(rows
                    .next()
                    .map(|row| buf[..row.len()].copy_from_slice(row))
                    .map(|_| line))
            })?;
            out
        }
    } else {
        let mut out = RgbaImage::new(out_w, out_h);
        let mut read = |buf: &mut [u8]| {
            reader
                .read_row(buf)
                .map(|row| row.map(|_| buf.len()))
                .map_err(|e| png_error(e, cap))
        };
        Reduction {
            sample,
            factor,
            width,
            out_w,
            out_h,
            out: &mut out,
            watchdog: &watchdog,
        }
        .run(&mut read)?;
        out
    };
    let orientation = orientation_of(info);
    if orientation != image::metadata::Orientation::NoTransforms {
        let mut image = DynamicImage::ImageRgba8(out);
        image.apply_orientation(orientation);
        out = image.into_rgba8();
    }
    Ok(Decoded { rgba: out, factor })
}

/// Decoder bookkeeping (inflate state, row buffers) the watchdog counts on top of the frame.
const FRAME_HEADROOM: u64 = 1 << 20;

fn interlaced_refusal(cap: u64) -> ScodeError {
    ScodeError::new(
        ErrorCode::Unsupported,
        "interlaced PNG over the decode cap: it has no row-streaming decoder",
    )
    .with_detail(format!("decodeCap:{}", crate::memory::cap_label(cap)))
}

/// A box-filter reduction in progress: rows go in through [`Reduction::run`], `out` fills up.
struct Reduction<'a> {
    sample: Sample,
    factor: u32,
    width: u32,
    out_w: u32,
    out_h: u32,
    out: &'a mut RgbaImage,
    watchdog: &'a Watchdog,
}

impl Reduction<'_> {
    /// Feeds `next`'s rows (each `stride * width` bytes) through the filter into `out`.
    fn run(
        &mut self,
        mut next: impl FnMut(&mut [u8]) -> ScodeResult<Option<usize>>,
    ) -> ScodeResult<()> {
        let (sample, factor, width, out_w, out_h) =
            (self.sample, self.factor, self.width, self.out_w, self.out_h);
        let (out, watchdog) = (&mut *self.out, self.watchdog);
        let stride = sample.stride();
        let mut buf = vec![0u8; stride * width as usize];
        let mut acc = vec![0u64; out_w as usize * 4];
        let mut rows = 0u32;
        let mut out_y = 0u32;
        while let Some(len) = next(&mut buf)? {
            let row = &buf[..len.min(buf.len())];
            if factor == 1 {
                if out_y < out_h {
                    for (cx, pixel) in row.chunks_exact(stride).enumerate() {
                        out.put_pixel(cx as u32, out_y, sample.rgba(pixel));
                    }
                    out_y += 1;
                }
            } else {
                sample.accumulate(row, factor, out_w, width, &mut acc);
                rows += 1;
                if rows == factor {
                    if out_y < out_h {
                        flush(&acc, rows, factor, width, out_w, out, out_y);
                        out_y += 1;
                    }
                    rows = 0;
                    acc.iter_mut().for_each(|a| *a = 0);
                }
            }
            watchdog.check()?;
        }
        if rows > 0 && out_y < out_h {
            flush(&acc, rows, factor, width, out_w, out, out_y);
            out_y += 1;
        }
        if out_y != out_h {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                format!("truncated PNG: {out_y} of {out_h} rows"),
            ));
        }
        Ok(())
    }
}

/// One block's alpha-premultiplied sums as a straight pixel: each colour is `Σ(c·a) / Σa`.
fn flush(
    acc: &[u64],
    rows: u32,
    factor: u32,
    width: u32,
    out_w: u32,
    out: &mut RgbaImage,
    out_y: u32,
) {
    for cx in 0..out_w {
        let columns = ((cx + 1) * factor).min(width) - cx * factor;
        let count = u64::from(rows * columns);
        let base = cx as usize * 4;
        let alpha = acc[base + 3];
        let pixel = Rgba([
            (acc[base] / alpha.max(1)) as u8,
            (acc[base + 1] / alpha.max(1)) as u8,
            (acc[base + 2] / alpha.max(1)) as u8,
            (alpha / count) as u8,
        ]);
        out.put_pixel(cx, out_y, pixel);
    }
}

#[derive(Clone, Copy)]
struct Sample {
    channels: usize,
    bytes: usize,
}

impl Sample {
    fn from_png((color, depth): (ColorType, BitDepth)) -> ScodeResult<Self> {
        let channels = match color {
            ColorType::Grayscale => 1,
            ColorType::GrayscaleAlpha => 2,
            ColorType::Rgb => 3,
            ColorType::Rgba => 4,
            ColorType::Indexed => return Err(ScodeError::internal("palette after EXPAND")),
        };
        let bytes = match depth {
            BitDepth::Sixteen => 2,
            BitDepth::Eight => 1,
            _ => return Err(ScodeError::internal("sample depth after EXPAND/STRIP_16")),
        };
        Ok(Self { channels, bytes })
    }

    fn stride(self) -> usize {
        self.channels * self.bytes
    }

    fn rgba(self, pixel: &[u8]) -> Rgba<u8> {
        let v = |i: usize| pixel[i * self.bytes];
        let rgba = match self.channels {
            1 => [v(0), v(0), v(0), 255],
            2 => [v(0), v(0), v(0), v(1)],
            3 => [v(0), v(1), v(2), 255],
            _ => [v(0), v(1), v(2), v(3)],
        };
        Rgba(rgba)
    }

    fn accumulate(&self, row: &[u8], factor: u32, out_w: u32, width: u32, acc: &mut [u64]) {
        let stride = self.stride();
        if row.len() < stride * width as usize {
            return;
        }
        for cx in 0..out_w {
            let start = cx * factor * stride as u32;
            let end = ((cx + 1) * factor).min(width) * stride as u32;
            let base = cx as usize * 4;
            for pixel in row[start as usize..end as usize].chunks_exact(stride) {
                let rgba = self.rgba(pixel);
                let alpha = u64::from(rgba[3]);
                acc[base] += u64::from(rgba[0]) * alpha;
                acc[base + 1] += u64::from(rgba[1]) * alpha;
                acc[base + 2] += u64::from(rgba[2]) * alpha;
                acc[base + 3] += alpha;
            }
        }
    }
}

fn png_error(error: png::DecodingError, cap: u64) -> ScodeError {
    match error {
        png::DecodingError::LimitsExceeded => crate::memory::cap_error("decoder allocation", cap),
        other => ScodeError::new(ErrorCode::Parse, format!("decode: {other}")),
    }
}

fn undecodable(format: Format) -> ScodeError {
    ScodeError::new(
        ErrorCode::Unsupported,
        format!(
            "{}: {}",
            format.name(),
            format.undecodable_reason().unwrap_or("no decoder")
        ),
    )
}

/// Whether the reduced path can serve `info` at `factor` (over the cap only PNG streams).
// why: zune-jpeg 0.5.15 has no DCT scaling; `set_max_width` refuses the image (src/headers.rs:215) instead, so JPEG over the cap cannot be reduced at decode time.
pub fn reduced_possible(info: &Info, factor: u32) -> bool {
    factor >= 2 && info.format.streams()
}

/// Downscales `image` so its long edge is at most `max_edge`, aspect kept, never upscaled.
#[must_use]
pub fn fit_to_edge(image: &RgbaImage, max_edge: u32) -> RgbaImage {
    let (w, h) = image.dimensions();
    let long = w.max(h);
    if long <= max_edge {
        return image.clone();
    }
    let scale = f64::from(max_edge) / f64::from(long);
    let (tw, th) = (
        ((f64::from(w) * scale).round() as u32).max(1),
        ((f64::from(h) * scale).round() as u32).max(1),
    );
    resize_premultiplied(image, tw, th)
}

/// `image` seen as 16-bit premultiplied RGBA, for `imageops::resize`, which averages the
/// channels straight and would otherwise bleed a transparent pixel's colour into its neighbours.
struct Premultiplied<'a>(&'a RgbaImage);

impl image::GenericImageView for Premultiplied<'_> {
    type Pixel = image::Rgba<u16>;

    fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn get_pixel(&self, x: u32, y: u32) -> image::Rgba<u16> {
        let Rgba([r, g, b, a]) = *self.0.get_pixel(x, y);
        let a = u16::from(a);
        image::Rgba([
            u16::from(r) * a,
            u16::from(g) * a,
            u16::from(b) * a,
            a * 255,
        ])
    }
}

/// Resamples `image` to `w × h` with a Triangle filter over premultiplied alpha; straight output.
#[must_use]
pub fn resize_premultiplied(image: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let resized = image::imageops::resize(&Premultiplied(image), w, h, FilterType::Triangle);
    let mut out = RgbaImage::new(w, h);
    for (x, y, pixel) in resized.enumerate_pixels() {
        let alpha_sum = u32::from(pixel[3]);
        let scaled = |value: u32| value.checked_div(alpha_sum).map_or(0, |v| v.min(255) as u8);
        let straight = |sum: u16| scaled(u32::from(sum) * 255 + alpha_sum / 2);
        out.put_pixel(
            x,
            y,
            Rgba([
                straight(pixel[0]),
                straight(pixel[1]),
                straight(pixel[2]),
                ((alpha_sum + 127) / 255).min(255) as u8,
            ]),
        );
    }
    out
}

/// The `w × h` device-pixel tile at (`x`, `y`) from a decode at `factor` source pixels per device pixel.
#[must_use]
pub fn crop_tile(
    decoded: &Decoded,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    factor: u32,
) -> Option<RgbaImage> {
    let (iw, ih) = decoded.rgba.dimensions();
    if decoded.factor == factor {
        let (dw, dh) = (iw, ih);
        if x >= dw || y >= dh || x + w > dw || y + h > dh {
            return None;
        }
        return Some(image::imageops::crop_imm(&decoded.rgba, x, y, w, h).to_image());
    }
    let (sx, sy) = (x.checked_mul(factor)?, y.checked_mul(factor)?);
    let (sw, sh) = (w.checked_mul(factor)?, h.checked_mul(factor)?);
    if sx.checked_add(sw)? > iw || sy.checked_add(sh)? > ih {
        return None;
    }
    Some(resize_premultiplied(
        &image::imageops::crop_imm(&decoded.rgba, sx, sy, sw, sh).to_image(),
        w,
        h,
    ))
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, ImageFormat};

    use super::*;

    const CAP: u64 = crate::memory::DECODE_CAP;

    fn png_bytes(w: u32, h: u32, f: impl Fn(u32, u32) -> Rgba<u8>) -> Vec<u8> {
        let mut image = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                image.put_pixel(x, y, f(x, y));
            }
        }
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn info(head: &[u8], len: u64) -> Info {
        crate::header::inspect(head, len).unwrap()
    }

    fn tmpfile(bytes: &[u8]) -> (tempfile::TempDir, File) {
        let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
        let path = dir.path().join("fixture.png");
        std::fs::write(&path, bytes).unwrap();
        let file = File::open(path).unwrap();
        (dir, file)
    }

    fn png16_bytes(w: u32, h: u32, f: impl Fn(u32, u32) -> [u16; 4]) -> Vec<u8> {
        let mut image = ImageBuffer::<Rgba<u16>, Vec<u16>>::new(w, h);
        for y in 0..h {
            for x in 0..w {
                image.put_pixel(x, y, image::Rgba(f(x, y)));
            }
        }
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn interlaced_bytes(w: u32, h: u32, f: impl Fn(u32, u32) -> [u16; 4]) -> Vec<u8> {
        let mut samples = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                samples.push(f(x, y));
            }
        }
        let at = |x: u32, y: u32| samples[(y * w + x) as usize];
        const PASSES: [(u32, u32, u32, u32); 7] = [
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ];
        let mut raw = Vec::new();
        for (x0, y0, dx, dy) in PASSES {
            let pass_w = w.saturating_sub(x0).div_ceil(dx);
            let pass_h = h.saturating_sub(y0).div_ceil(dy);
            for py in 0..pass_h {
                raw.push(0);
                for px in 0..pass_w {
                    for v in at(x0 + px * dx, y0 + py * dy) {
                        raw.extend_from_slice(&v.to_be_bytes());
                    }
                }
            }
        }
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[16, 6, 0, 0, 1]);
        append_chunk(&mut bytes, b"IHDR", &ihdr);
        append_chunk(&mut bytes, b"IDAT", &zlib_stored(&raw));
        append_chunk(&mut bytes, b"IEND", &[]);
        bytes
    }

    fn zlib_stored(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x78, 0x01];
        let blocks = data.chunks(65_525).collect::<Vec<_>>();
        for (index, block) in blocks.iter().enumerate() {
            let len = block.len() as u16;
            out.push(if index + 1 == blocks.len() {
                0x01
            } else {
                0x00
            });
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(block);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in data {
            a = (a + u32::from(byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        out.extend_from_slice(&((b << 16) | a).to_be_bytes());
        out
    }

    fn append_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        let mut crc = !0u32;
        for &b in &out[out.len() - body.len() - 4..] {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
    }

    fn cut_deflate(bytes: &[u8], keep: usize) -> Vec<u8> {
        let mut out = bytes[..8].to_vec();
        let mut rest = &bytes[8..];
        let mut cut = false;
        while rest.len() >= 12 {
            let len = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            let kind: &[u8; 4] = rest[4..8].try_into().unwrap();
            let body = &rest[8..8 + len];
            if kind == b"IDAT" && !cut {
                cut = true;
                append_chunk(&mut out, kind, &body[..keep.min(len)]);
            } else if kind != b"IDAT" {
                append_chunk(&mut out, kind, body);
            }
            rest = &rest[12 + len..];
        }
        out
    }

    fn near(actual: [u8; 4], expected: [u8; 4], tolerance: u8) -> bool {
        (0..4)
            .into_iter()
            .all(|c| actual[c].abs_diff(expected[c]) <= tolerance)
    }

    fn sample16(x: u32, _: u32) -> [u16; 4] {
        [(x << 8) as u16, 0x7F00, 0x1200, 0x7000]
    }

    fn assert_16_bit_full_decode(bytes: &[u8], w: u32, h: u32) {
        let (dir, file) = tmpfile(bytes);
        let info = info(bytes, bytes.len() as u64);
        let decoded = full(&file, &info, CAP).unwrap();
        let peak = u64::try_from(memtag::watched_high()).unwrap();
        eprintln!(
            "16-bit {w}x{h}: accounted {:?} B, RGBA8 {} B, peak {peak} B",
            info.decoded_bytes(),
            decoded.rgba.as_raw().len()
        );
        assert_eq!(decoded.factor, 1);
        assert_eq!(decoded.rgba.dimensions(), (w, h));
        assert_eq!(decoded.rgba.get_pixel(100, 7).0, [100, 127, 0x12, 0x70]);
        assert_eq!(decoded.rgba.get_pixel(0, h - 1).0, [0, 127, 0x12, 0x70]);
        assert!(
            peak <= u64::from(w) * u64::from(h) * 8,
            "peak {peak} B is over the 8 bytes/pixel accounted"
        );
        assert_eq!(info.decoded_bytes(), Some(u64::from(w) * u64::from(h) * 8));
        drop(dir);
    }

    #[test]
    fn m24_a_16_bit_full_decode_holds_no_more_than_its_accounted_bytes() {
        assert_16_bit_full_decode(&png16_bytes(600, 400, sample16), 600, 400);
    }

    #[test]
    fn m24_b_16_bit_interlaced_full_decode_holds_no_more_than_its_accounted_bytes() {
        assert_16_bit_full_decode(&interlaced_bytes(600, 400, sample16), 600, 400);
    }

    #[test]
    fn low_b_grey_alpha_keeps_transparency_in_a_reduced_decode() {
        let image = image::GrayAlphaImage::from_pixel(8, 6, image::LumaA([100, 40]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let reduced = stream_png(&file, &info, 2, CAP).unwrap();
        assert_eq!(reduced.rgba.dimensions(), (4, 3));
        assert_eq!(reduced.rgba.get_pixel(1, 1).0, [100, 100, 100, 40]);
        let whole = full(&file, &info, CAP).unwrap();
        assert_eq!(whole.rgba.get_pixel(1, 1).0, [100, 100, 100, 40]);
        drop(dir);
    }

    #[test]
    fn low_a_an_interlaced_png_reduces_to_its_pixels_not_to_black() {
        let bytes = interlaced_bytes(16, 12, |x, _| {
            if x < 8 {
                [0xC800, 0, 0, 0xFF00]
            } else {
                [0, 0, 0xC800, 0]
            }
        });
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let reduced = stream_png(&file, &info, 2, CAP).unwrap();
        assert_eq!(reduced.rgba.dimensions(), (8, 6));
        assert_eq!(reduced.rgba.get_pixel(0, 0).0, [200, 0, 0, 255]);
        assert_eq!(reduced.rgba.get_pixel(7, 5).0, [0, 0, 0, 0]);
        let whole = full(&file, &info, CAP).unwrap();
        assert_eq!(whole.rgba.get_pixel(7, 5).0, [200, 0, 0, 255]);
        assert_eq!(whole.rgba.get_pixel(8, 5).0, [0, 0, 200, 0]);
        drop(dir);
    }

    #[test]
    fn low_e_fit_to_edge_and_tiles_are_alpha_premultiplied() {
        let image = RgbaImage::from_fn(64, 48, |x, _| {
            Rgba(if x < 32 {
                [200, 0, 0, 255]
            } else {
                [0, 0, 200, 0]
            })
        });
        let small = fit_to_edge(&image, 16);
        assert_eq!(small.dimensions(), (16, 12));
        let (inner, edge, clear) = (
            small.get_pixel(7, 6).0,
            small.get_pixel(8, 6).0,
            small.get_pixel(15, 6).0,
        );
        eprintln!("fit_to_edge: {inner:?} {edge:?} {clear:?}");
        assert!(near(inner, [200, 0, 0, 223], 4), "{inner:?}");
        assert!(near(edge, [200, 0, 0, 32], 8), "{edge:?}");
        assert_eq!(clear, [0, 0, 0, 0]);
        let decoded = Decoded {
            rgba: image,
            factor: 1,
        };
        let tile = crop_tile(&decoded, 0, 0, 32, 24, 2).unwrap();
        let edge = tile.get_pixel(15, 12).0;
        eprintln!("crop_tile: {edge:?}");
        assert!(near(edge, [200, 0, 0, 223], 4), "{edge:?}");
    }

    #[test]
    fn low_f_a_truncated_deflate_stream_is_a_parse_error() {
        let whole = png_bytes(64, 48, |_, _| Rgba([10, 200, 30, 128]));
        let bytes = cut_deflate(&whole, 8);
        assert!(bytes.len() < whole.len());
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let error = match full(&file, &info, CAP) {
            Ok(decoded) => panic!("full decode answered {} pixels", decoded.rgba.len()),
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::Parse, "{error:?}");
        let error = match stream_png(&file, &info, 2, CAP) {
            Ok(decoded) => panic!("reduced decode answered {} pixels", decoded.rgba.len()),
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::Parse, "{error:?}");
        drop(dir);
    }

    #[test]
    fn full_decode_keeps_straight_alpha() {
        let bytes = png_bytes(9, 7, |x, y| Rgba([x as u8 * 20, y as u8 * 30, 7, 128]));
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let decoded = full(&file, &info, CAP).unwrap();
        assert_eq!(decoded.factor, 1);
        assert_eq!(decoded.rgba.dimensions(), (9, 7));
        assert_eq!(decoded.rgba.get_pixel(3, 2).0, [60, 60, 7, 128]);
        assert_eq!(decoded.rgba.get_pixel(3, 2).0[3], 128);
        drop(dir);
    }

    #[test]
    fn streaming_reduced_decode_averages_blocks() {
        let bytes = png_bytes(8, 6, |x, _| {
            Rgba([u8::from(x < 4) * 200, 0, u8::from(x >= 4) * 200, 255])
        });
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let decoded = stream_png(&file, &info, 2, CAP).unwrap();
        assert_eq!(decoded.factor, 2);
        assert_eq!(decoded.rgba.dimensions(), (4, 3));
        assert_eq!(decoded.rgba.get_pixel(0, 0).0, [200, 0, 0, 255]);
        assert_eq!(decoded.rgba.get_pixel(3, 2).0, [0, 0, 200, 255]);
        let odd = stream_png(&file, &info, 3, CAP).unwrap();
        assert_eq!(odd.rgba.dimensions(), (2, 2));
        assert_eq!(odd.rgba.get_pixel(1, 1).0, [66, 0, 133, 255]);
        let quarter = stream_png(&file, &info, 4, CAP).unwrap();
        assert_eq!(quarter.rgba.dimensions(), (2, 1));
        assert_eq!(quarter.rgba.get_pixel(1, 0).0, [0, 0, 200, 255]);
        assert_eq!(
            stream_png(&file, &info, 1, CAP).unwrap().rgba.dimensions(),
            (8, 6)
        );
        drop(dir);
    }

    #[test]
    fn tiles_from_full_and_reduced_decodes() {
        let decoded = Decoded {
            rgba: RgbaImage::from_fn(2048, 1536, |x, y| {
                Rgba([(x / 256) as u8 * 30, (y / 256) as u8 * 30, 0, 255])
            }),
            factor: 1,
        };
        let tile = crop_tile(&decoded, 0, 0, 512, 512, 1).unwrap();
        assert_eq!(tile.dimensions(), (512, 512));
        assert_eq!(tile.get_pixel(511, 511).0, [30, 30, 0, 255]);
        assert_eq!(
            crop_tile(&decoded, 1536, 1024, 512, 512, 1)
                .unwrap()
                .get_pixel(511, 511)
                .0,
            [210, 150, 0, 255]
        );
        let half = crop_tile(&decoded, 0, 0, 512, 512, 2).unwrap();
        assert_eq!(half.dimensions(), (512, 512));
        assert_eq!(half.get_pixel(511, 511).0, [90, 90, 0, 255]);
        assert_eq!(half.get_pixel(400, 10).0, [90, 0, 0, 255]);
        assert!(crop_tile(&decoded, 2048, 0, 512, 512, 1).is_none());
        assert!(crop_tile(&decoded, 1024, 512, 512, 512, 2).is_none());
        let reduced = Decoded {
            rgba: RgbaImage::from_fn(600, 350, |x, _| Rgba([x as u8, 0, 0, 255])),
            factor: 2,
        };
        let tile = crop_tile(&reduced, 0, 0, 512, 350, 2).unwrap();
        assert_eq!(tile.dimensions(), (512, 350));
        assert_eq!(tile.get_pixel(511, 349).0, [255, 0, 0, 255]);
        assert!(crop_tile(&reduced, 0, 0, 512, 512, 2).is_none());
    }

    #[test]
    fn fit_keeps_aspect_and_never_upscales() {
        let image = RgbaImage::new(6000, 4000);
        assert_eq!(fit_to_edge(&image, 2048).dimensions(), (2048, 1365));
        assert_eq!(fit_to_edge(&image, 4096).dimensions(), (4096, 2731));
        assert_eq!(fit_to_edge(&image, 6000).dimensions(), (6000, 4000));
    }

    #[test]
    fn m24_c_a_16_bit_png_past_a_small_cap_is_refused_before_any_decode() {
        let bytes = png16_bytes(120, 60, sample16);
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let error = full(&file, &info, 57_599).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
        assert_eq!(error.message, "image exceeds 57599 bytes decode cap");
        assert!(!info.fits_cap(57_599));
        assert!(info.fits_cap(57_600));
        assert!(full(&file, &info, 1 << 20).is_ok());
        let reduced = stream_png(&file, &info, 2, 1 << 20).unwrap();
        assert_eq!(reduced.rgba.dimensions(), (60, 30));
        drop(dir);
    }

    #[test]
    fn low_a_an_interlaced_png_past_a_small_cap_is_refused_with_a_reason() {
        let bytes = interlaced_bytes(16, 12, sample16);
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let error = stream_png(&file, &info, 2, 512).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
        assert!(error.message.contains("interlaced"), "{error:?}");
        assert_eq!(
            stream_png(&file, &info, 2, 2 << 20)
                .unwrap()
                .rgba
                .dimensions(),
            (8, 6)
        );
        drop(dir);
    }

    #[test]
    fn reduced_decodes_average_premultiplied_alpha() {
        let bytes = png_bytes(4, 4, |x, _| {
            Rgba(if x % 2 == 0 {
                [200, 0, 0, 255]
            } else {
                [0, 0, 200, 0]
            })
        });
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let decoded = stream_png(&file, &info, 2, CAP).unwrap();
        assert_eq!(decoded.rgba.get_pixel(1, 1).0, [200, 0, 0, 127]);
        drop(dir);
    }
}
