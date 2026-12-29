use super::*;
use image::{
    ExtendedColorType,
    codecs::{gif::GifEncoder, jpeg::JpegEncoder},
};
use serde_json::json;

fn block(mime: &str, bytes: &[u8]) -> Value {
    json!({"type":"image","source":{"type":"base64", "media_type":mime,"data":STANDARD.encode(bytes)}})
}

fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    JpegEncoder::new(&mut bytes)
        .encode(
            &vec![64; (width * height * 3) as usize],
            width,
            height,
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    bytes
}

#[test]
fn only_size_reduction_above_the_observed_byte_boundary_can_explain_a_reencode() {
    let mut original = jpeg(24, 24);
    let compressed = block("image/jpeg", &original);
    original.resize(512_000, 0);
    assert!(!transformed_image(
        &block("image/jpeg", &original),
        &compressed
    ));
    original.push(0);
    let before = block("image/jpeg", &original);
    assert!(transformed_image(&before, &compressed));
    assert!(!transformed_image(
        &before,
        &block("image/jpeg", &jpeg(24, 23))
    ));
    assert!(!transformed_image(
        &before,
        &block("image/png", &jpeg(24, 24))
    ));
    assert!(!transformed_image(
        &before,
        &block("image/jpeg", b"malformed")
    ));
}

#[test]
fn scaled_jpeg_and_gif_keep_the_original_aspect_ratio() {
    let mut gif = Vec::new();
    GifEncoder::new(&mut gif)
        .encode(&vec![42; 2048 * 4 * 3], 2048, 4, ExtendedColorType::Rgb8)
        .unwrap();
    let scaled = block("image/jpeg", &jpeg(2000, 4));
    for before in [
        block("image/gif", &gif),
        block("image/jpeg", &jpeg(2048, 4)),
    ] {
        assert!(transformed_image(&before, &scaled));
        assert!(!transformed_image(
            &before,
            &block("image/jpeg", &jpeg(2000, 6))
        ));
        assert!(!transformed_image(
            &before,
            &block("image/jpeg", &jpeg(1999, 4))
        ));
    }
}

fn riff(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let len = body.len() as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((12 + len + len % 2).to_le_bytes());
    bytes.extend(b"WEBP");
    bytes.extend(tag);
    bytes.extend(len.to_le_bytes());
    bytes.extend(body);
    if !len.is_multiple_of(2) {
        bytes.push(0);
    }
    bytes
}

#[test]
fn webp_canvas_sizes_are_bounded_by_the_declared_chunk() {
    let frame = |width: u16| {
        let mut body = vec![0x10, 3, 0, 0x9d, 1, 0x2a];
        body.extend(width.to_le_bytes());
        body.extend(4u16.to_le_bytes());
        riff(b"VP8 ", &body)
    };
    let vp8 = frame(2048);
    let mut lossless = vec![0x2f];
    lossless.extend((2047u32 | (3 << 14)).to_le_bytes());
    let vp8l = riff(b"VP8L", &lossless);
    let vp8x = riff(b"VP8X", &[0, 0, 0, 0, 255, 7, 0, 3, 0, 0]);
    for raw in [vp8, vp8l, vp8x] {
        assert_eq!(webp_dimensions(&raw), Some((2048, 4)));
        assert!(transformed_image(
            &block("image/webp", &raw),
            &block("image/webp", &frame(2000))
        ));
        for len in 0..raw.len() {
            assert_eq!(webp_dimensions(&raw[..len]), None);
        }
        let mut bad = raw;
        bad[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(webp_dimensions(&bad), None);
    }
    assert_eq!(webp_dimensions(&riff(b"VP8 ", &[0; 10])), None);
    assert_eq!(
        webp_dimensions(&riff(b"VP8L", &[0x2f, 0, 0, 0, 0x80])),
        None
    );
}
