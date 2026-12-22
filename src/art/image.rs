use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

const JPEG_QUALITY: u8 = 90;

/// A clean, size-limited cover image, ready to save or embed.
#[derive(Clone, Debug)]
pub struct Picture {
    pub data: Vec<u8>,
    pub png: bool,
    pub width: u32,
    pub height: u32,
}

impl Picture {
    pub fn extension(&self) -> &'static str {
        if self.png {
            "png"
        } else {
            "jpg"
        }
    }
}

/// Decode an image, shrink it to fit `max_dimension` and encode it again as
/// `format` ("jpeg" or "png"). Transparent images always become PNG.
pub fn normalize(data: &[u8], max_dimension: u32, format: &str) -> Result<Picture, image::ImageError> {
    let mut decoder = ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    if max_dimension > 0 && image.width().max(image.height()) > max_dimension {
        image = image.resize(max_dimension, max_dimension, image::imageops::FilterType::Lanczos3);
    }
    let (width, height) = (image.width(), image.height());
    let png = format == "png" || has_transparency(&image);
    let mut out = std::io::Cursor::new(Vec::new());
    if png {
        image.write_to(&mut out, ImageFormat::Png)?;
    } else {
        let image = match image {
            gray @ DynamicImage::ImageLuma8(_) => gray,
            other => DynamicImage::ImageRgb8(other.into_rgb8()),
        };
        image.write_with_encoder(JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY))?;
    }
    Ok(Picture { data: out.into_inner(), png, width, height })
}

fn has_transparency(image: &DynamicImage) -> bool {
    image.color().has_alpha() && image.to_rgba8().pixels().any(|p| p.0[3] < 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COVER: &[u8] = include_bytes!("../../tests/fixtures/76df3287-6cda-33eb-8e9a-044b5e15ffdd.jpg");

    fn size(data: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory(data).unwrap();
        (image.width(), image.height())
    }

    fn png(alpha: u8) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(10, 10, image::Rgba([255, 0, 0, alpha]));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn keeps_small_images_at_their_size() {
        let picture = normalize(COVER, 1200, "jpeg").unwrap();
        assert!(!picture.png);
        assert_eq!((picture.width, picture.height), (494, 500));
        assert_eq!(size(&picture.data), (494, 500));
    }

    #[test]
    fn shrinks_large_images() {
        let picture = normalize(COVER, 100, "jpeg").unwrap();
        assert_eq!(size(&picture.data), (picture.width, picture.height));
        assert_eq!(picture.height, 100);
    }

    #[test]
    fn chooses_the_format() {
        assert!(normalize(&png(128), 1200, "jpeg").unwrap().png);
        assert!(!normalize(&png(255), 1200, "jpeg").unwrap().png);
        let picture = normalize(COVER, 1200, "png").unwrap();
        assert_eq!(image::guess_format(&picture.data).unwrap(), ImageFormat::Png);
    }

    #[test]
    fn rejects_other_data() {
        assert!(normalize(b"not an image", 1200, "jpeg").is_err());
    }
}
