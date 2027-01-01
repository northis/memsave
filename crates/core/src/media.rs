//! Image validation, HEIC/legacy conversion and thumbnails.

use crate::config::Config;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader};
use std::io::Cursor;
use std::path::Path;

/// Formats accepted by `inspect_image`, mapped to (extension, mime, needs_conversion).
const EXTENSIONS: &[(&str, &str, &str, bool)] = &[
    ("JPEG", "jpg", "image/jpeg", false),
    ("MPO", "jpg", "image/jpeg", false),
    ("PNG", "png", "image/png", false),
    ("WEBP", "webp", "image/webp", false),
    ("GIF", "gif", "image/gif", false),
    ("HEIF", "heic", "image/heic", true),
    ("HEIC", "heic", "image/heic", true),
    ("AVIF", "avif", "image/avif", false),
    ("BMP", "bmp", "image/bmp", true),
    ("TIFF", "tif", "image/tiff", true),
];

const CONVERT_TO_JPEG: &[&str] = &["heic", "heif", "bmp", "tif", "tiff"];

/// The upload is not a supported bitmap image.
#[derive(Debug, Clone)]
pub struct UnsupportedImage(pub String);

impl std::fmt::Display for UnsupportedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for UnsupportedImage {}

#[derive(Debug, Clone)]
pub struct ImageInfo {
    pub extension: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    pub needs_conversion: bool,
}

#[derive(Debug, Clone)]
pub struct Prepared {
    pub display_name: String,
    pub original_name: Option<String>,
    pub thumb_name: String,
    pub extension: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
}

/// Register the pure-Rust HEIC decoder with the `image` crate once.
fn register_decoders() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = heifer::image_crate::register_image_decoder_hooks();
    });
}

/// The format name matching `EXTENSIONS`, or `None` for anything not accepted.
fn format_name(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        ImageFormat::Jpeg => Some("JPEG"),
        ImageFormat::Png => Some("PNG"),
        ImageFormat::WebP => Some("WEBP"),
        ImageFormat::Gif => Some("GIF"),
        ImageFormat::Bmp => Some("BMP"),
        ImageFormat::Tiff => Some("TIFF"),
        ImageFormat::Avif => Some("AVIF"),
        _ if looks_like_heif(bytes) => Some("HEIC"),
        _ => None,
    }
}

/// HEIF-family files start with an `ftyp` box naming a heic/heif/mif1 brand.
fn looks_like_heif(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let brand = &bytes[8..12];
    matches!(
        brand,
        b"heic"
            | b"heix"
            | b"hevc"
            | b"heim"
            | b"heis"
            | b"hevm"
            | b"hevs"
            | b"mif1"
            | b"msf1"
            | b"avif"
    )
}

/// Decode the bytes with the right decoder (heifer for HEIF) and check the pixel cap.
fn decode(bytes: &[u8], max_pixels: u64) -> Result<DynamicImage, UnsupportedImage> {
    register_decoders();
    if looks_like_heif(bytes) {
        let decoder = heifer::image_crate::HeifDecoder::new(Cursor::new(bytes))
            .map_err(|_| UnsupportedImage("image could not be decoded".to_string()))?;
        use image::ImageDecoder;
        let (width, height) = decoder.dimensions();
        if (width as u64) * (height as u64) > max_pixels {
            return Err(UnsupportedImage("image is too large in pixels".to_string()));
        }
        let image = DynamicImage::from_decoder(decoder)
            .map_err(|_| UnsupportedImage("image could not be decoded".to_string()))?;
        return Ok(image);
    }
    let format = image::guess_format(bytes)
        .map_err(|_| UnsupportedImage("not a supported image".to_string()))?;
    let image = ImageReader::with_format(Cursor::new(bytes), format)
        .decode()
        .map_err(|_| UnsupportedImage("image could not be decoded".to_string()))?;
    if (image.width() as u64) * (image.height() as u64) > max_pixels {
        return Err(UnsupportedImage("image is too large in pixels".to_string()));
    }
    Ok(image)
}

/// Validate the bytes and report their dimensions and extension.
pub fn inspect_image(config: &Config, data: &[u8]) -> Result<ImageInfo, UnsupportedImage> {
    let format =
        format_name(data).ok_or_else(|| UnsupportedImage("not a supported image".to_string()))?;
    let entry = EXTENSIONS
        .iter()
        .find(|(name, ..)| *name == format)
        .ok_or_else(|| UnsupportedImage(format!("unsupported format: {format}")))?;
    let image = decode(data, config.max_pixels)?;
    Ok(ImageInfo {
        extension: entry.1.to_string(),
        mime: entry.2.to_string(),
        width: image.width(),
        height: image.height(),
        animated: matches!(format, "GIF" | "WEBP"),
        needs_conversion: entry.3,
    })
}

fn flatten(image: DynamicImage) -> image::RgbImage {
    let rgba = image.to_rgba8();
    let mut background = image::RgbImage::new(rgba.width(), rgba.height());
    for (x, y, pixel) in rgba.enumerate_pixels() {
        let alpha = pixel[3] as f32 / 255.0;
        let r = (pixel[0] as f32 * alpha + 255.0 * (1.0 - alpha)) as u8;
        let g = (pixel[1] as f32 * alpha + 255.0 * (1.0 - alpha)) as u8;
        let b = (pixel[2] as f32 * alpha + 255.0 * (1.0 - alpha)) as u8;
        background.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    background
}

fn encode_jpeg(image: &image::RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder.encode_image(image).expect("jpeg encode");
    out
}

fn encode_webp(image: &image::RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    let encoder = WebPEncoder::new_lossless(&mut out);
    encoder
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .expect("webp encode");
    out
}

fn resize(image: &image::RgbImage, max_side: u32) -> image::RgbImage {
    let (w, h) = (image.width(), image.height());
    if w <= max_side && h <= max_side {
        return image.clone();
    }
    let scale = (max_side as f32 / w as f32).min(max_side as f32 / h as f32);
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    image::imageops::resize(image, nw, nh, FilterType::Lanczos3)
}

/// Convert an image for web display and build its thumbnail.
///
/// The original file stays on disk. HEIC/HEIF/BMP/TIFF get a JPEG display copy;
/// everything browser-readable is served under the original extension.
pub fn prepare_image(
    config: &Config,
    src: &Path,
    sha: &str,
    original_name: &str,
    original_extension: &str,
) -> anyhow::Result<Prepared> {
    let bytes = std::fs::read(src)?;
    let image = decode(&bytes, config.max_pixels)?;
    let (width, height) = (image.width(), image.height());
    let rgb = flatten(image);

    let (display_ext, display_mime, display_name) = if CONVERT_TO_JPEG.contains(&original_extension)
    {
        let display_name = format!("{sha}.jpg");
        let display_path = config.images_dir.join(&display_name);
        if display_path != src {
            std::fs::write(&display_path, encode_jpeg(&rgb, 92))?;
        }
        ("jpg", "image/jpeg".to_string(), display_name)
    } else {
        (
            original_extension,
            Config::media_type(original_extension),
            original_name.to_string(),
        )
    };

    let thumb_name = format!("{sha}.webp");
    let thumb = resize(&rgb, 720);
    std::fs::write(config.thumbs_dir.join(&thumb_name), encode_webp(&thumb))?;

    Ok(Prepared {
        display_name: display_name.clone(),
        original_name: if display_name != original_name {
            Some(original_name.to_string())
        } else {
            None
        },
        thumb_name,
        extension: display_ext.to_string(),
        mime: display_mime.to_string(),
        width,
        height,
    })
}

/// A small JPEG used for the vision request; never stored permanently.
pub fn ai_derivative(
    config: &Config,
    src: &Path,
    max_side: u32,
) -> anyhow::Result<(Vec<u8>, String)> {
    let bytes = std::fs::read(src)?;
    let image = decode(&bytes, config.max_pixels)?;
    let rgb = flatten(image);
    let small = resize(&rgb, max_side);
    Ok((encode_jpeg(&small, 85), "image/jpeg".to_string()))
}

/// (width, height) of a stored image file.
pub fn image_dimensions(config: &Config, src: &Path) -> anyhow::Result<(u32, u32)> {
    let bytes = std::fs::read(src)?;
    let image = decode(&bytes, config.max_pixels)?;
    Ok((image.width(), image.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(dir: &std::path::Path) -> Config {
        let config = crate::config::with_data_dir(dir);
        config.ensure_dirs().unwrap();
        config
    }

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 128])
        });
        encode_jpeg(&image, 85)
    }

    #[test]
    fn inspect_and_prepare_jpeg() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let data = jpeg(640, 480);
        let info = inspect_image(&config, &data).unwrap();
        assert_eq!(info.extension, "jpg");
        assert_eq!(info.mime, "image/jpeg");
        assert_eq!((info.width, info.height), (640, 480));

        let src = config.images_dir.join("abc.jpg");
        std::fs::write(&src, &data).unwrap();
        let prepared = prepare_image(&config, &src, "abc", "abc.jpg", "jpg").unwrap();
        assert_eq!(prepared.display_name, "abc.jpg");
        assert_eq!(prepared.thumb_name, "abc.webp");
        assert!(config.thumbs_dir.join("abc.webp").is_file());
        let thumb = image::open(config.thumbs_dir.join("abc.webp")).unwrap();
        assert!(thumb.width().max(thumb.height()) <= 720);
    }

    #[test]
    fn inspect_rejects_svg() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        assert!(inspect_image(&config, b"<svg xmlns='http://www.w3.org/2000/svg'></svg>").is_err());
        assert!(inspect_image(&config, b"not an image at all").is_err());
    }

    #[test]
    fn ai_derivative_is_small_jpeg() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let src = config.images_dir.join("big.jpg");
        std::fs::write(&src, jpeg(3000, 1200)).unwrap();
        let (derivative, mime) = ai_derivative(&config, &src, 800).unwrap();
        assert_eq!(mime, "image/jpeg");
        let image = image::load_from_memory(&derivative).unwrap();
        assert!(image.width().max(image.height()) <= 800);
    }

    #[test]
    fn png_thumbnail_is_at_most_720() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let image = image::RgbaImage::from_fn(1600, 900, |x, y| {
            image::Rgba([(x % 255) as u8, (y % 255) as u8, 40, 255])
        });
        let mut data = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut data), ImageFormat::Png)
            .unwrap();
        let src = config.images_dir.join("wide.png");
        std::fs::write(&src, &data).unwrap();
        let prepared = prepare_image(&config, &src, "wide", "wide.png", "png").unwrap();
        assert_eq!(prepared.extension, "png");
        assert_eq!(prepared.mime, "image/png");
        assert_eq!(prepared.width, 1600);
        let thumb = image::open(config.thumbs_dir.join(&prepared.thumb_name)).unwrap();
        assert!(thumb.width().max(thumb.height()) <= 720);
    }
}
