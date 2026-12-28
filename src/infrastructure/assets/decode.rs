//! Bounded decoding: the header is checked before memory for the pixels is reserved.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, ImageReader, ImageResult, Limits};

/// Decodes an image of at most `max_edge` pixels per side and `max_bytes` of decoded pixels. A tiny
/// file can announce enormous dimensions, so anything beyond is refused from the header alone.
pub fn decode_bounded(
    raw_bytes: &[u8],
    format: ImageFormat,
    max_edge: u32,
    max_bytes: u64,
) -> ImageResult<DynamicImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_edge);
    limits.max_image_height = Some(max_edge);
    limits.max_alloc = Some(max_bytes);
    let mut reader = ImageReader::with_format(Cursor::new(raw_bytes), format);
    reader.limits(limits);
    reader.decode()
}

#[cfg(test)]
mod tests {
    use image::{ImageError, RgbImage};

    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::new(width, height))
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_side_or_a_size_beyond_the_limit_is_refused_in_every_format() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let raw = encoded(300, 40, format);
            assert!(decode_bounded(&raw, format, 300, MIB).is_ok());
            for (max_edge, max_bytes) in [(299, MIB), (300, 300 * 40 * 3 - 1)] {
                assert!(
                    matches!(
                        decode_bounded(&raw, format, max_edge, max_bytes),
                        Err(ImageError::Limits(_))
                    ),
                    "{format:?} {max_edge} {max_bytes}"
                );
            }
        }
    }

    #[test]
    fn enormous_dimensions_are_refused_from_the_header_alone() {
        // The pixels are missing: only a reader that stops at the header reports a limit.
        let mut raw = encoded(64, 64, ImageFormat::Png);
        raw.truncate(33);
        raw[16..20].copy_from_slice(&13_000u32.to_be_bytes());
        raw[20..24].copy_from_slice(&13_000u32.to_be_bytes());
        let crc = crc32(&raw[12..29]);
        raw[29..33].copy_from_slice(&crc.to_be_bytes());
        raw.extend_from_slice(b"\x00\x00\x00\x00IDAT");
        raw.extend_from_slice(&crc32(b"IDAT").to_be_bytes());
        assert!(matches!(
            decode_bounded(&raw, ImageFormat::Png, 6_000, 160 * MIB),
            Err(ImageError::Limits(_))
        ));
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |c, _| {
                (c >> 1) ^ (0xEDB8_8320 * (c & 1))
            })
        })
    }
}
