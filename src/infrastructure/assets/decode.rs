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
/// frame inside before it compares the two sizes. It takes that frame from a `VP8 ` chunk or, in an
/// animation, from whatever chunk follows an `ALPH` one, so both are checked wherever they are.
fn webp_frame_exceeds(raw_bytes: &[u8], max_edge: u32) -> bool {
    (0..raw_bytes.len()).any(|at| {
        let frame = match raw_bytes.get(at..at + 4) {
            Some(b"VP8 ") => Some(at),
            Some(b"ALPH") => end_of_chunk(raw_bytes, at),
            _ => None,
        };
        frame
            .and_then(|start| raw_bytes.get(start..start.checked_add(18)?))
            .is_some_and(|chunk| lossy_edge(chunk) > max_edge)
    })
}

/// Where the next chunk starts: after the name, the size, the data and the byte that pads it.
fn end_of_chunk(raw_bytes: &[u8], at: usize) -> Option<usize> {
    let size: [u8; 4] = raw_bytes.get(at + 4..at + 8)?.try_into().ok()?;
    let size = usize::try_from(u32::from_le_bytes(size)).ok()?;
    at.checked_add(8)?.checked_add(size)?.checked_add(size & 1)
}

/// Longest side in the 18 bytes of a chunk header and lossy frame header, or 0 when the start code
/// of a frame is not there and the decoder refuses it.
fn lossy_edge(chunk: &[u8]) -> u32 {
    if chunk[11..14] != [0x9D, 0x01, 0x2A] {
        return 0;
    }
    let edge = |at: usize| u32::from(u16::from_le_bytes([chunk[at], chunk[at + 1]]) & 0x3FFF);
    edge(14).max(edge(16))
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

    fn webp_chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let size = u32::try_from(data.len()).unwrap().to_le_bytes();
        [&name[..], &size, data, &[0][..data.len() % 2]].concat()
    }

    /// An extended WebP with a canvas of 100 x 100 pixels.
    fn webp_file(flags: u8, chunks: &[Vec<u8>]) -> Vec<u8> {
        let canvas = webp_chunk(b"VP8X", &[flags, 0, 0, 0, 99, 0, 0, 99, 0, 0]);
        webp_chunk(b"RIFF", &[b"WEBP", &canvas[..], &chunks.concat()].concat())
    }

    /// Start of a lossy frame of `edge` x `edge` pixels.
    fn lossy_frame(edge: u16) -> Vec<u8> {
        let size = edge.to_le_bytes();
        [&[0x10, 0, 0, 0x9D, 0x01, 0x2A][..], &size, &size, &[0; 20]].concat()
    }

    #[test]
    fn a_webp_frame_larger_than_its_canvas_is_refused() {
        let still = |edge| webp_file(0, &[webp_chunk(b"VP8 ", &lossy_frame(edge))]);
        // The decoder does not read the name of the chunk after the transparency of an animation.
        let animated = |edge| {
            let place = [0, 0, 0, 0, 0, 0, 99, 0, 0, 99, 0, 0, 10, 0, 0, 0];
            let alpha = webp_chunk(b"ALPH", &[0; 100 * 100 + 1]);
            let frame = webp_chunk(b"JUNK", &lossy_frame(edge));
            let anmf = webp_chunk(b"ANMF", &[&place[..], &alpha, &frame].concat());
            webp_file(0x12, &[webp_chunk(b"ANIM", &[0; 6]), anmf])
        };
        let decode = |raw: &[u8]| decode_bounded(raw, ImageFormat::WebP, 6_000, 160 * MIB);
        for edge in [16_383, 6_001] {
            assert!(matches!(decode(&still(edge)), Err(ImageError::Limits(_))));
            assert!(matches!(
                decode(&animated(edge)),
                Err(ImageError::Limits(_))
            ));
        }
        // Within the limit the decoder itself reads the frame: a wrong size is its own error.
        assert!(matches!(decode(&still(101)), Err(ImageError::Decoding(_))));
        assert!(!matches!(
            decode(&animated(100)),
            Err(ImageError::Limits(_))
        ));
        assert!(webp_frame_exceeds(&animated(100), 99));
        // A cut file has no frame to check and does not panic.
        let whole = animated(16_383);
        for end in (0..200).chain(whole.len() - 40..whole.len() - 20) {
            assert!(!webp_frame_exceeds(&whole[..end], 6_000), "{end}");
        }
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |c, _| {
                (c >> 1) ^ (0xEDB8_8320 * (c & 1))
            })
        })
    }
}
