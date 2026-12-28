use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use codec::{Detail, Work};
use image::{
    ColorType, GenericImageView, ImageEncoder, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage,
    codecs::{gif::GifEncoder, jpeg::JpegEncoder, png::PngEncoder},
};
use serde_json::{Value, json};
use std::time::Duration;

fn url(format: &str, bytes: &[u8]) -> String {
    format!("data:image/{format};base64,{}", STANDARD.encode(bytes))
}

fn png(w: u32, h: u32) -> String {
    let image = RgbaImage::from_pixel(w, h, Rgba([200, 50, 30, 255]));
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(image.as_raw(), w, h, ColorType::Rgba8.into())
        .unwrap();
    url("png", &out)
}

fn part(url: &str) -> Value {
    json!({"type":"input_image", "image_url":url})
}

fn decode(url: &Value) -> (image::DynamicImage, ImageFormat) {
    let encoded = url.as_str().unwrap().split_once(',').unwrap().1;
    let raw = STANDARD.decode(encoded).unwrap();
    let format = image::guess_format(&raw).unwrap();
    (
        image::load_from_memory_with_format(&raw, format).unwrap(),
        format,
    )
}

#[test]
fn detail_matches_codex_patch_and_side_limits() {
    assert_eq!(Detail::Standard.size(2048, 2048), (1600, 1600));
    assert_eq!(Detail::Standard.size(8192, 1), (2048, 1));
    assert_eq!(Detail::Original.size(6000, 6000), (3200, 3200));
    assert_eq!(Detail::Original.size(6001, 6), (6000, 6));
    assert_eq!(Detail::Original.size(2048, 2048), (2048, 2048));
    assert!(Detail::new("low").is_none());
}

#[tokio::test]
async fn replace_image_urls_in_content_and_output_only() {
    let image = png(2049, 3);
    let original = format!(
        "{{ \"input\":[{{\"output\":[{{\"image_url\":\"{image}\",\"type\":\"input_image\",\"detail\":\"high\"}}],\"content\":[{{\"type\":\"input_image\",\"image_url\":\"{image}\"}},{{\"type\":\"input_image\",\"detail\":\"original\",\"image_url\":\"{image}\"}}]}}], \"other\":\"{image}\", \"text\":\"  leave  \\u0061  \" }}"
    );
    let images = Arc::new(Images::default());
    let body = images.fit(Bytes::from(original.clone())).await;
    let got: Value = serde_json::from_slice(&body).unwrap();
    let output = &got["input"][0]["output"][0]["image_url"];
    let content = &got["input"][0]["content"];
    assert_eq!(output, &content[0]["image_url"]);
    assert_eq!(decode(output).0.dimensions(), (2048, 3));
    assert_eq!(content[1]["image_url"], image);
    assert_eq!(got["other"], image);
    assert_eq!(
        std::str::from_utf8(&body).unwrap(),
        original.replacen(&image, output.as_str().unwrap(), 2)
    );
}

#[tokio::test]
async fn leaves_compliant_unsupported_external_and_non_image_parts_byte_exact() {
    let small = png(64, 64);
    let big = png(2049, 2);
    let data = json!({"input":[{"content":[
        part(&small), part("data:image/webp;base64,UklGRgAAAABXRUJQ"),
        part("data:image/png;base64,eA"), part("https://image.example.invalid/test.png"),
        json!({"type":"input_image","detail":"low","image_url":big}),
        json!({"type":"input_text","image_url":big})
    ]}], "output":[part(&big)]});
    let body = Bytes::from(format!(
        "{}\n",
        serde_json::to_string_pretty(&data).unwrap()
    ));
    let out = Arc::new(Images::default()).fit(body.clone()).await;
    assert_eq!(out, body);
    assert_eq!(out.as_ptr(), body.as_ptr());
}

#[tokio::test]
async fn converts_first_gif_frame_and_writes_jpeg_at_quality_85() {
    let mut gif = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut gif);
        for color in [[200, 50, 30, 255], [20, 3, 220, 255]] {
            let frame = image::Frame::new(RgbaImage::from_pixel(2, 3, Rgba(color)));
            encoder.encode_frame(frame).unwrap();
        }
    }
    let mut jpeg = Vec::new();
    let source = RgbImage::from_fn(4096, 4, |x, _| Rgb([(x / 16 % 256) as u8, 90, 200]));
    JpegEncoder::new_with_quality(&mut jpeg, 100)
        .encode_image(&source)
        .unwrap();
    let raw_jpeg = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg)
        .unwrap()
        .into_rgba8();
    let mut expected = Vec::new();
    JpegEncoder::new_with_quality(&mut expected, 85)
        .encode_image(&image::imageops::resize(
            &raw_jpeg,
            2048,
            2,
            image::imageops::FilterType::Triangle,
        ))
        .unwrap();
    let b = json!({"input":[{"content":[part(&url("gif", &gif)), part(&url("jpeg", &jpeg))]}]});
    let body = Arc::new(Images::default())
        .fit(Bytes::from(b.to_string()))
        .await;
    let got: Value = serde_json::from_slice(&body).unwrap();
    let tuple = &got["input"][0]["content"];
    let (gif, format) = decode(&tuple[0]["image_url"]);
    assert_eq!(format, ImageFormat::Png);
    assert_eq!(gif.dimensions(), (2, 3));
    assert_eq!(gif.get_pixel(0, 0), Rgba([200, 50, 30, 255]));
    assert_eq!(tuple[1]["image_url"], url("jpeg", &expected));
}

#[tokio::test]
async fn resizes_full_size_png_and_baseline_jpeg_with_the_scratch_budget() {
    let (width, height) = (2560, 1440);
    let source = RgbImage::from_pixel(width, height, Rgb([200, 50, 30]));
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode_image(&source)
        .unwrap();
    assert!(jpeg.windows(2).any(|bytes| bytes == [0xff, 0xc0]));
    drop(source);
    let images = Arc::new(Images::default());
    let mut fitted = Vec::new();
    for data in [png(width, height), url("jpeg", &jpeg)] {
        let request = json!({"input":[{"content":[part(&data)]}]});
        let output = images.fit(Bytes::from(request.to_string())).await;
        let processed: Value = serde_json::from_slice(&output).unwrap();
        let (image, format) = decode(&processed["input"][0]["content"][0]["image_url"]);
        fitted.push((format, image.dimensions()));
    }
    assert_eq!(
        fitted,
        [
            (ImageFormat::Png, (2048, 1152)),
            (ImageFormat::Jpeg, (2048, 1152))
        ]
    );
}

fn png_header(width: u32, height: u32, depth: u8) -> String {
    let mut header = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([depth, 6, 0, 0, 0]);
    url("png", &header)
}

#[test]
fn reserves_from_geometry_and_depth_without_decoding() {
    let normal = png_header(8000, 8000, 8);
    let work = Work::read(&normal, Detail::Standard).unwrap();
    assert!((250 * MIB..MAX_IMAGE).contains(&work.bytes()));
    for data in [
        png_header(8000, 8000, 16),
        png_header(u32::MAX, u32::MAX, 16),
        png_header(8000, 0, 8),
    ] {
        assert!(Work::read(&data, Detail::Standard).is_none());
    }
}

#[tokio::test]
async fn concurrent_images_wait_for_batch_room_and_cancel_without_leaking_it() {
    let images = Arc::new(Images::default());
    let hold = images.memory.clone().acquire_many_owned(400).await.unwrap();
    let workers = images.workers.clone();
    let blocked = |images: Arc<Images>, width| async move {
        let b = json!({"input":[{"content":[part(&png_header(width, 8000, 8))]}]});
        let b = Bytes::from(b.to_string());
        assert_eq!(images.fit(b.clone()).await, b);
    };
    let a = tokio::spawn(blocked(images.clone(), 8000));
    let b = tokio::spawn(blocked(images.clone(), 7999));
    tokio::time::timeout(Duration::from_secs(2), async {
        while workers.available_permits() > 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!a.is_finished());
    assert!(!b.is_finished());
    a.abort();
    let released = tokio::time::timeout(Duration::from_secs(2), workers.acquire_many(3))
        .await
        .unwrap()
        .unwrap();
    drop(released);
    assert!(!b.is_finished());
    drop(hold);
    tokio::time::timeout(Duration::from_secs(2), b)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(images.memory.available_permits(), MAX_BATCH / MIB);
}
