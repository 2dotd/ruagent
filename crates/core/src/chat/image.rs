//! Port of docker-agent `pkg/chat/image.go`.

use std::io::{Cursor, Read};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::io::Reader as ImageReader;
use image::{ColorType, DynamicImage, ImageEncoder, ImageError};
use thiserror::Error;

use super::image_metadata::{ImageResizeResult, MAX_IMAGE_BYTES, MAX_IMAGE_DIMENSION};

// Bound both the longest axis and the pixel buffer before decoding (Go
// `maxDecodedDimension` / `maxDecodedPixels`).
const MAX_DECODED_DIMENSION: i64 = 20_000;
const MAX_DECODED_PIXELS: i64 = 16_000_000;
// Go `jpegQuality`: the default JPEG encoding quality.
const JPEG_QUALITY: u8 = 80;

/// Go `chat.ErrImageDimensions` and the wrapped decode/encoding errors of
/// [`resize_image`].
#[derive(Debug, Error)]
pub enum ResizeImageError {
    /// Go `ErrImageDimensions`: the declared input dimensions were rejected
    /// before pixel decoding. Callers must not fall back to using the original
    /// image.
    #[error("image dimensions too large: {width}x{height} (1..{max_dimension} per axis, max {max_pixels} pixels)")]
    Dimensions {
        width: i64,
        height: i64,
        max_dimension: i64,
        max_pixels: i64,
    },
    /// Go wraps decoder/reader failures with "decode image: %w".
    #[error("decode image: {0}")]
    Decode(#[source] ImageError),
    /// Go wraps `errors.Join(errPNG, errJPEG)` from pickSmallestEncoding.
    #[error("picking smallest encoding: {0}")]
    PickSmallestEncoding(String),
    #[error("image exceeds size limit after all resize attempts: {size} bytes (limit {limit})")]
    ExceedsSizeLimit { size: usize, limit: usize },
}

/// Go `image.Config` — width/height only, the fields this port uses. Negative
/// values are possible when constructed by tests; [`validate_image_dimensions`]
/// rejects them before any pixel decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageConfig {
    pub width: i64,
    pub height: i64,
}

/// Go `chat.ResizeImage`: takes raw image bytes and ensures they fit within
/// provider limits (max 2000×2000 pixels, max 4.5 MB). If the image already
/// fits, it is returned unchanged. Otherwise it is scaled down (preserving
/// aspect ratio) and re-encoded.
///
/// The function tries to produce the smallest output by comparing PNG and JPEG
/// encoding, and progressively reducing JPEG quality and dimensions if needed.
pub fn resize_image(data: &[u8], mime_type: &str) -> Result<ImageResizeResult, ResizeImageError> {
    // Check the declared dimensions before decoding: the decoder allocates the
    // full pixel buffer up front, so an oversized header must be rejected while
    // only the header has been parsed.
    let cfg = decode_config(data)?;
    let img = decode_image_pixels(&mut Cursor::new(data), &cfg)?;

    let orig_w = img.width() as i64;
    let orig_h = img.height() as i64;

    // If the image already fits within all limits, return unchanged.
    if orig_w <= MAX_IMAGE_DIMENSION
        && orig_h <= MAX_IMAGE_DIMENSION
        && data.len() <= MAX_IMAGE_BYTES
    {
        return Ok(ImageResizeResult {
            data: data.to_vec(),
            mime_type: mime_type.to_string(),
            original_width: orig_w,
            original_height: orig_h,
            width: orig_w,
            height: orig_h,
            resized: false,
        });
    }

    // Scale down to fit within MAX_IMAGE_DIMENSION, preserving aspect ratio.
    let (mut new_w, mut new_h) =
        fit_dimensions(orig_w, orig_h, MAX_IMAGE_DIMENSION, MAX_IMAGE_DIMENSION);
    let resized = scale_image(&img, new_w, new_h);

    // Try both PNG and JPEG at default quality, pick the smaller one.
    let (mut best, mut best_mime) = pick_smallest_encoding(&resized)?;

    // If still over the byte limit, try JPEG with decreasing quality.
    if best.len() > MAX_IMAGE_BYTES {
        for &q in &[70u8, 55, 40] {
            match encode_jpeg(&resized, q) {
                Ok(encoded) => {
                    if encoded.len() < best.len() {
                        best = encoded;
                        best_mime = "image/jpeg".to_string();
                    }
                    if best.len() <= MAX_IMAGE_BYTES {
                        break;
                    }
                }
                Err(e) => tracing::debug!(quality = q, error = %e, "JPEG encoding failed"),
            }
        }
    }

    // If still over, progressively reduce dimensions.
    if best.len() > MAX_IMAGE_BYTES {
        for &scale in &[0.75f64, 0.50, 0.35, 0.25] {
            let scaled_w = ((new_w as f64) * scale) as i64;
            let scaled_h = ((new_h as f64) * scale) as i64;
            let scaled_w = scaled_w.max(1);
            let scaled_h = scaled_h.max(1);
            let smaller = scale_image(&img, scaled_w, scaled_h);
            for &q in &[80u8, 55, 40] {
                match encode_jpeg(&smaller, q) {
                    Ok(encoded) => {
                        if encoded.len() < best.len() {
                            best = encoded;
                            best_mime = "image/jpeg".to_string();
                            new_w = scaled_w;
                            new_h = scaled_h;
                        }
                        if best.len() <= MAX_IMAGE_BYTES {
                            break;
                        }
                    }
                    Err(e) => {
                        tracing::debug!(quality = q, scale, error = %e, "JPEG encoding failed")
                    }
                }
            }
            if best.len() <= MAX_IMAGE_BYTES {
                break;
            }
        }
    }

    if best.len() > MAX_IMAGE_BYTES {
        return Err(ResizeImageError::ExceedsSizeLimit {
            size: best.len(),
            limit: MAX_IMAGE_BYTES,
        });
    }

    Ok(ImageResizeResult {
        data: best,
        mime_type: best_mime,
        original_width: orig_w,
        original_height: orig_h,
        width: new_w,
        height: new_h,
        resized: true,
    })
}

/// Go `chat.ValidateImageDimensions`: checks an image header against the
/// pixel decoder's limits.
pub fn validate_image_dimensions(cfg: &ImageConfig) -> Result<(), ResizeImageError> {
    let (w, h) = (cfg.width, cfg.height);
    if w <= 0
        || h <= 0
        || w > MAX_DECODED_DIMENSION
        || h > MAX_DECODED_DIMENSION
        || w > MAX_DECODED_PIXELS / h
    {
        return Err(ResizeImageError::Dimensions {
            width: w,
            height: h,
            max_dimension: MAX_DECODED_DIMENSION,
            max_pixels: MAX_DECODED_PIXELS,
        });
    }
    Ok(())
}

/// Go `decodeImagePixels` (package-private): validates the declared
/// dimensions, then decodes pixels. Rejected dimensions must not start a
/// pixel decode.
pub(crate) fn decode_image_pixels<R: Read>(
    r: &mut R,
    cfg: &ImageConfig,
) -> Result<DynamicImage, ResizeImageError> {
    validate_image_dimensions(cfg)?;
    let mut data = Vec::new();
    r.read_to_end(&mut data)
        .map_err(|e| ResizeImageError::Decode(ImageError::IoError(e)))?;
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| ResizeImageError::Decode(ImageError::IoError(e)))?;
    reader.decode().map_err(ResizeImageError::Decode)
}

/// Go `image.DecodeConfig` over the registered decoders (jpeg/png/webp).
fn decode_config(data: &[u8]) -> Result<ImageConfig, ResizeImageError> {
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| ResizeImageError::Decode(ImageError::IoError(e)))?;
    let (w, h) = reader.into_dimensions().map_err(ResizeImageError::Decode)?;
    Ok(ImageConfig {
        width: w as i64,
        height: h as i64,
    })
}

/// Go `fitDimensions` (package-private): returns new dimensions that fit
/// within max_w×max_h while preserving the aspect ratio of w×h.
fn fit_dimensions(w: i64, h: i64, max_w: i64, max_h: i64) -> (i64, i64) {
    if w <= max_w && h <= max_h {
        return (w, h);
    }
    let ratio_w = max_w as f64 / w as f64;
    let ratio_h = max_h as f64 / h as f64;
    let ratio = ratio_w.min(ratio_h);
    let mut new_w = (w as f64 * ratio) as i64;
    let mut new_h = (h as f64 * ratio) as i64;
    if new_w < 1 {
        new_w = 1;
    }
    if new_h < 1 {
        new_h = 1;
    }
    (new_w, new_h)
}

/// Go `scaleImage` (package-private): resizes img to the given dimensions
/// using CatmullRom (bicubic) interpolation.
fn scale_image(img: &DynamicImage, w: i64, h: i64) -> DynamicImage {
    img.resize_exact(w as u32, h as u32, FilterType::CatmullRom)
}

/// Go `pickSmallestEncoding` (package-private): encodes the image as both PNG
/// and JPEG and returns whichever is smaller.
fn pick_smallest_encoding(img: &DynamicImage) -> Result<(Vec<u8>, String), ResizeImageError> {
    match (encode_png(img), encode_jpeg(img, JPEG_QUALITY)) {
        (Err(e_png), Err(e_jpeg)) => {
            // Go joins both errors; keep both messages like errors.Join.
            Err(ResizeImageError::PickSmallestEncoding(format!(
                "{e_png}\n{e_jpeg}"
            )))
        }
        (Err(_), Ok(jpeg_data)) => Ok((jpeg_data, "image/jpeg".to_string())),
        (Ok(png_data), Err(_)) => Ok((png_data, "image/png".to_string())),
        (Ok(png_data), Ok(jpeg_data)) => {
            if png_data.len() <= jpeg_data.len() {
                Ok((png_data, "image/png".to_string()))
            } else {
                Ok((jpeg_data, "image/jpeg".to_string()))
            }
        }
    }
}

/// Go `encodePNG` (package-private).
fn encode_png(img: &DynamicImage) -> image::ImageResult<Vec<u8>> {
    let mut buf = Vec::new();
    // Go png.Encode accepts any image.Image; the port's representation is
    // RGBA (scaled images are always RGBA).
    let rgba = img.to_rgba8();
    PngEncoder::new(&mut buf).write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        ColorType::Rgba8,
    )?;
    Ok(buf)
}

/// Go `encodeJPEG` (package-private). Go's jpeg.Encode accepts RGBA; the Rust
/// JPEG encoder needs 3-channel input, so convert first. Deviation from Go is
/// byte-level encoder output, not semantics (documented in the ledger).
fn encode_jpeg(img: &DynamicImage, quality: u8) -> image::ImageResult<Vec<u8>> {
    let mut buf = Vec::new();
    let rgb = img.to_rgb8();
    JpegEncoder::new_with_quality(&mut buf, quality).write_image(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        ColorType::Rgb8,
    )?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go createTestPNG (image_test.go): solid-color RGBA(255,0,0,255) PNG.
    fn create_test_png(w: u32, h: u32) -> Vec<u8> {
        let buf = image::ImageBuffer::from_fn(w, h, |_, _| image::Rgba([255, 0, 0, 255]));
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(buf.as_raw(), w, h, ColorType::Rgba8)
            .unwrap();
        out
    }

    // Go createTestJPEG (image_test.go): solid-color RGBA(0,128,255,255)
    // JPEG at quality 90.
    fn create_test_jpeg(w: u32, h: u32) -> Vec<u8> {
        let buf = image::ImageBuffer::from_fn(w, h, |_, _| image::Rgba([0, 128, 255, 255]));
        let rgb = DynamicImage::ImageRgba8(buf).to_rgb8();
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 90)
            .write_image(rgb.as_raw(), rgb.width(), rgb.height(), ColorType::Rgb8)
            .unwrap();
        out
    }

    #[test]
    fn fit_dimensions_cases() {
        // Go TestFitDimensions.
        let cases = [
            ("already fits", 800, 600, 2000, 2000, 800, 600),
            ("too wide", 4000, 2000, 2000, 2000, 2000, 1000),
            ("too tall", 1000, 4000, 2000, 2000, 500, 2000),
            ("both too large", 4000, 3000, 2000, 2000, 2000, 1500),
            ("square", 3000, 3000, 2000, 2000, 2000, 2000),
        ];
        for (name, w, h, max_w, max_h, want_w, want_h) in cases {
            let (got_w, got_h) = fit_dimensions(w, h, max_w, max_h);
            assert_eq!(got_w, want_w, "{name} width");
            assert_eq!(got_h, want_h, "{name} height");
        }
    }

    #[test]
    fn resize_image_no_resize_needed() {
        // Go TestResizeImage_NoResizeNeeded.
        let data = create_test_png(100, 100);
        let result = resize_image(&data, "image/png").unwrap();

        assert!(!result.resized);
        assert_eq!(result.data, data);
        assert_eq!(result.mime_type, "image/png");
        assert_eq!(result.width, 100);
        assert_eq!(result.height, 100);
        assert_eq!(result.original_width, 100);
        assert_eq!(result.original_height, 100);
    }

    #[test]
    fn resize_image_scales_down() {
        // Go TestResizeImage_ScalesDown.
        // Create an image larger than MAX_IMAGE_DIMENSION.
        let data = create_test_png(4000, 3000);
        let result = resize_image(&data, "image/png").unwrap();

        assert!(result.resized);
        assert_eq!(result.original_width, 4000);
        assert_eq!(result.original_height, 3000);
        assert_eq!(result.width, 2000);
        assert_eq!(result.height, 1500);
        assert!(!result.data.is_empty());
    }

    #[test]
    fn resize_image_jpeg() {
        // Go TestResizeImage_JPEG.
        let data = create_test_jpeg(3000, 2000);
        let result = resize_image(&data, "image/jpeg").unwrap();

        assert!(result.resized);
        assert_eq!(result.width, 2000);
        assert!(result.height <= 1334); // 2000 * (2000/3000) ≈ 1333
    }

    #[test]
    fn decode_image_errors_are_not_dimension_errors() {
        // Go TestDecodeImageErrorsAreNotDimensionErrors (image_bomb_test.go).
        let err = resize_image(&[], "image/png").unwrap_err();
        assert!(matches!(err, ResizeImageError::Decode(_)));
        assert!(!matches!(err, ResizeImageError::Dimensions { .. }));

        let mut empty = std::io::empty();
        let err = decode_image_pixels(
            &mut empty,
            &ImageConfig {
                width: 1,
                height: 1,
            },
        )
        .unwrap_err();
        assert!(matches!(err, ResizeImageError::Decode(_)));
        assert!(!matches!(err, ResizeImageError::Dimensions { .. }));
    }

    #[test]
    fn decode_image_pixels_dimensions() {
        // Go TestDecodeImagePixelsDimensions (image_bomb_test.go): only the
        // config varies; the pixel decoder always has an ordinary tiny PNG.
        let data = create_test_png(2, 1);
        let cases = [
            ("at width limit", 20_000, 1, false),
            ("at height limit", 1, 20_000, false),
            ("over width limit", 20_001, 1, true),
            ("over height limit", 1, 20_001, true),
            ("at area limit", 4_000, 4_000, false),
            ("over area limit", 13_267, 1_206, true), // 16_000_002 pixels
            ("zero width", 0, 1, true),
            ("zero height", 1, 0, true),
            ("negative width", -1, 1, true),
            ("negative height", 1, -1, true),
        ];
        for (name, width, height, reject) in cases {
            let mut reader = CountingReader::new(&data);
            let got = decode_image_pixels(&mut reader, &ImageConfig { width, height });
            if reject {
                let err = got.unwrap_err();
                assert!(
                    matches!(err, ResizeImageError::Dimensions { .. }),
                    "{name}: {err}"
                );
                assert!(
                    err.to_string()
                        .contains(&format!("image dimensions too large: {width}x{height}")),
                    "{name}: {err}"
                );
                assert_eq!(
                    reader.read_bytes(),
                    0,
                    "{name}: rejected dimensions must not start a pixel decode"
                );
            } else {
                let img = got.unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(
                    (img.width() as i64, img.height() as i64),
                    (2, 1),
                    "{name}: bounds"
                );
            }
        }
    }

    /// Mirrors Go `bytes.Reader` for the "reader untouched on rejection"
    /// assertion.
    struct CountingReader<'a> {
        data: &'a [u8],
        pos: usize,
    }

    impl<'a> CountingReader<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self { data, pos: 0 }
        }
        fn read_bytes(&self) -> usize {
            self.pos
        }
    }

    impl Read for CountingReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = (&self.data[self.pos..]).read(buf)?;
            self.pos += n;
            Ok(n)
        }
    }
}
