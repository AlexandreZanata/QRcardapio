//! Bounded decoding: the header is checked before memory for the pixels is reserved.

use std::io::Cursor;

use image::error::{LimitError, LimitErrorKind};
use image::{DynamicImage, ImageError, ImageFormat, ImageReader, ImageResult, Limits};

/// Decodes an image of at most `max_edge` pixels per side and `max_bytes` of decoded pixels. A tiny
/// file can announce enormous dimensions, so anything beyond is refused from the header alone.
pub fn decode_bounded(
    raw_bytes: &[u8],
    format: ImageFormat,
    max_edge: u32,
    max_bytes: u64,
) -> ImageResult<DynamicImage> {
    if format == ImageFormat::WebP && webp_frame_exceeds(raw_bytes, max_edge) {
        return Err(ImageError::Limits(LimitError::from_kind(
            LimitErrorKind::DimensionError,
        )));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_edge);
    limits.max_image_height = Some(max_edge);
    limits.max_alloc = Some(max_bytes);
    let mut reader = ImageReader::with_format(Cursor::new(raw_bytes), format);
    reader.limits(limits);
    reader.decode()
}

/// An extended WebP announces the size of its canvas, and the decoder reserves memory for the lossy
/// frame inside before it compares the two sizes. Every such frame starts with this chunk header and
/// start code, wherever the file puts it.
fn webp_frame_exceeds(raw_bytes: &[u8], max_edge: u32) -> bool {
    raw_bytes.windows(18).any(|chunk| {
        let edge = |at: usize| u32::from(u16::from_le_bytes([chunk[at], chunk[at + 1]]) & 0x3FFF);
        chunk.starts_with(b"VP8 ")
            && chunk[11..14] == [0x9D, 0x01, 0x2A]
            && (edge(14) > max_edge || edge(16) > max_edge)
    })
}

#[cfg(test)]
mod tests {
    use image::RgbImage;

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

    #[test]
    fn a_webp_frame_larger_than_its_canvas_is_refused() {
        let chunk = |name: &[u8; 4], data: &[u8]| {
            let size = u32::try_from(data.len()).unwrap().to_le_bytes();
            [&name[..], &size, data].concat()
        };
        let webp = |edge: u16| {
            let canvas = [0, 0, 0, 0, 99, 0, 0, 99, 0, 0];
            let size = edge.to_le_bytes();
            let frame = [&[0x10, 0, 0, 0x9D, 0x01, 0x2A][..], &size, &size, &[0; 20]].concat();
            let body = [
                &b"WEBP"[..],
                &chunk(b"VP8X", &canvas),
                &chunk(b"VP8 ", &frame),
            ]
            .concat();
            chunk(b"RIFF", &body)
        };
        let refused = |edge| decode_bounded(&webp(edge), ImageFormat::WebP, 6_000, 160 * MIB);
        assert!(matches!(refused(16_383), Err(ImageError::Limits(_))));
        assert!(matches!(refused(6_001), Err(ImageError::Limits(_))));
        // Within the limit the decoder itself finds the wrong size.
        assert!(matches!(refused(100), Err(ImageError::Decoding(_))));
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |c, _| {
                (c >> 1) ^ (0xEDB8_8320 * (c & 1))
            })
        })
    }
}
