use moepie_protocol::reply::Gemini;

const SIZE: usize = (16 << 20) + 123;
const HEAD: &[u8] =
    br#"{"candidates":[{"content":{"parts":[{"inlineData":{"mimeType":"image/png","data":""#;
const TAIL: &[u8] = br#""}}]},"finishReason":"STOP"}]}"#;

#[test]
fn large_image_event_survives_split_data() {
    let mut codec = Gemini::new("fixture");
    let mut out = Vec::new();
    codec.read(Some(b"data: "), &mut out).unwrap();
    codec.read(Some(HEAD), &mut out).unwrap();
    let chunk = [b'A'; 8192];
    for n in (0..SIZE).step_by(chunk.len()) {
        codec
            .read(Some(&chunk[..chunk.len().min(SIZE - n)]), &mut out)
            .unwrap();
    }
    codec.read(Some(TAIL), &mut out).unwrap();
    assert!(out.is_empty());
    codec.read(Some(b"\r\n\r\n"), &mut out).unwrap();
    let body = out
        .strip_prefix(b"data: ")
        .unwrap()
        .strip_suffix(b"\n\n")
        .unwrap();
    check_image(body);
    assert!(codec.stopped());
}

#[test]
fn large_image_whole_preserves_bytes() {
    let mut data = Vec::with_capacity(HEAD.len() + SIZE + TAIL.len());
    data.extend_from_slice(HEAD);
    data.resize(HEAD.len() + SIZE, b'A');
    data.extend_from_slice(TAIL);
    let out = Gemini::new("fixture").whole(&data).unwrap();
    check_image(&out);
}

fn check_image(data: &[u8]) {
    let payload = data.strip_prefix(HEAD).unwrap().strip_suffix(TAIL).unwrap();
    assert_eq!(payload.len(), SIZE);
    assert!(payload.iter().all(|&b| b == b'A'));
}
