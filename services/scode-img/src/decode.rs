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

fn decode_error(error: image::ImageError) -> ScodeError {
    match error {
        image::ImageError::Limits(_) => crate::memory::cap_error("decoder allocation"),
        other => ScodeError::new(ErrorCode::Parse, format!("decode: {other}")),
    }
}

fn orientation_of(info: &Info) -> image::metadata::Orientation {
    u8::try_from(info.orientation)
        .ok()
        .and_then(image::metadata::Orientation::from_exif)
        .unwrap_or(image::metadata::Orientation::NoTransforms)
}

/// Whole-image decode of `info` (first frame), orientation applied, straight RGBA8; refused over the cap.
pub fn full(file: &File, info: &Info) -> ScodeResult<Decoded> {
    let format = info
        .format
        .image_format()
        .ok_or_else(|| undecodable(info.format))?;
    crate::header::check_complete(file, info)?;
    let watchdog = Watchdog::start();
    let mut reader = ImageReader::with_format(reader(file)?, format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(crate::memory::DECODE_CAP);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(decode_error)?;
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
    crate::memory::check_cap(width, height)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    image.apply_orientation(orientation_of(info));
    let rgba = image.into_rgba8();
    watchdog.check()?;
    Ok(Decoded { rgba, factor: 1 })
}

/// Reduced PNG decode by an integer `factor` box filter; output `floor(w/k) × floor(h/k)`.
pub fn stream_png_reduced(file: &File, info: &Info, factor: u32) -> ScodeResult<Decoded> {
    if info.format != Format::Png {
        return Err(undecodable(info.format));
    }
    if factor < 2 {
        return Err(ScodeError::new(ErrorCode::Parse, "factor must be ≥ 2"));
    }
    let watchdog = Watchdog::start();
    let mut decoder = png::Decoder::new(reader(file)?);
    decoder.set_transformations(
        Transformations::EXPAND | Transformations::STRIP_16 | Transformations::ALPHA,
    );
    // why: `png::Limits` defaults to 64 MiB and `read_info` charges the row buffers against it.
    decoder.set_limits(crate::memory::png_limits());
    let mut reader = decoder.read_info().map_err(png_error)?;
    let (width, height) = (reader.info().width, reader.info().height);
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
    let out_bytes = crate::memory::check_cap(out_w, out_h)?;
    if out_bytes == 0 {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("{width}x{height} is empty at 1/{factor}"),
        ));
    }
    let sample = Sample::from_png(reader.output_color_type())?;
    let mut out = RgbaImage::new(out_w, out_h);
    let mut acc = vec![0u64; out_w as usize * 4];
    let mut rows = 0u32;
    let mut out_y = 0u32;
    while let Some(row) = reader.next_row().map_err(png_error)? {
        let data = row.data();
        sample.accumulate(data, factor, out_w, width, &mut acc);
        rows += 1;
        if rows == factor {
            if out_y < out_h {
                flush(&acc, factor, factor, width, out_w, &mut out, out_y);
                out_y += 1;
            }
            rows = 0;
            acc.iter_mut().for_each(|a| *a = 0);
            watchdog.check()?;
        }
    }
    if rows > 0 && out_y < out_h {
        flush(&acc, rows, factor, width, out_w, &mut out, out_y);
        out_y += 1;
    }
    if out_y != out_h {
        return Err(ScodeError::new(
            ErrorCode::Parse,
            format!("truncated PNG: {out_y} of {out_h} reduced rows"),
        ));
    }
    let orientation = orientation_of(info);
    if orientation != image::metadata::Orientation::NoTransforms {
        let mut image = DynamicImage::ImageRgba8(out);
        image.apply_orientation(orientation);
        out = image.into_rgba8();
    }
    Ok(Decoded { rgba: out, factor })
}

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
        let pixel = Rgba([
            (acc[base] / count) as u8,
            (acc[base + 1] / count) as u8,
            (acc[base + 2] / count) as u8,
            (acc[base + 3] / count) as u8,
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

    fn rgba(self, pixel: &[u8]) -> Rgba<u8> {
        let v = |i: usize| pixel[i * self.bytes];
        let mut rgba = match (self.channels, self.bytes) {
            (1, _) => [v(0), v(0), v(0), 255],
            (2, _) => [v(0), v(0), v(0), v(1)],
            (3, 1) => [pixel[0], pixel[1], pixel[2], 255],
            (3, _) => [v(0), v(1), v(2), 255],
            (4, 1) => [pixel[0], pixel[1], pixel[2], pixel[3]],
            (4, _) => [v(0), v(1), v(2), v(3)],
            _ => [0; 4],
        };
        if self.channels < 4 {
            rgba[3] = 255;
        }
        Rgba(rgba)
    }

    fn accumulate(&self, row: &[u8], factor: u32, out_w: u32, width: u32, acc: &mut [u64]) {
        let stride = self.channels * self.bytes;
        if row.len() < stride * width as usize {
            return;
        }
        for cx in 0..out_w {
            let start = cx * factor * stride as u32;
            let end = ((cx + 1) * factor).min(width) * stride as u32;
            let base = cx as usize * 4;
            for pixel in row[start as usize..end as usize].chunks_exact(stride) {
                let rgba = self.rgba(pixel);
                for c in 0..4 {
                    acc[base + c] += u64::from(rgba[c]);
                }
            }
        }
    }
}

fn png_error(error: png::DecodingError) -> ScodeError {
    match error {
        png::DecodingError::LimitsExceeded => crate::memory::cap_error("decoder allocation"),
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
    image::imageops::resize(image, tw, th, FilterType::Triangle)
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
    Some(image::imageops::resize(
        &image::imageops::crop_imm(&decoded.rgba, sx, sy, sw, sh).to_image(),
        w,
        h,
        FilterType::Triangle,
    ))
}

#[cfg(test)]
mod tests {
    use image::ImageFormat;

    use super::*;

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

    #[test]
    fn full_decode_keeps_straight_alpha() {
        let bytes = png_bytes(9, 7, |x, y| Rgba([x as u8 * 20, y as u8 * 30, 7, 128]));
        let (dir, file) = tmpfile(&bytes);
        let info = info(&bytes, bytes.len() as u64);
        let decoded = full(&file, &info).unwrap();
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
        let decoded = stream_png_reduced(&file, &info, 2).unwrap();
        assert_eq!(decoded.factor, 2);
        assert_eq!(decoded.rgba.dimensions(), (4, 3));
        assert_eq!(decoded.rgba.get_pixel(0, 0).0, [200, 0, 0, 255]);
        assert_eq!(decoded.rgba.get_pixel(3, 2).0, [0, 0, 200, 255]);
        let odd = stream_png_reduced(&file, &info, 3).unwrap();
        assert_eq!(odd.rgba.dimensions(), (2, 2));
        assert_eq!(odd.rgba.get_pixel(1, 1).0, [66, 0, 133, 255]);
        let quarter = stream_png_reduced(&file, &info, 4).unwrap();
        assert_eq!(quarter.rgba.dimensions(), (2, 1));
        assert_eq!(quarter.rgba.get_pixel(1, 0).0, [0, 0, 200, 255]);
        assert!(stream_png_reduced(&file, &info, 1).is_err());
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
}
