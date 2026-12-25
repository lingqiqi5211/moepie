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

#[test]
fn whole_limit_accepts_exactly_64_mib() {
    use moepie_protocol::reply::Error;
    let mut data = Vec::with_capacity((64 << 20) + 1);
    data.extend_from_slice(HEAD);
    data.resize((64 << 20) - TAIL.len(), b'A');
    data.extend_from_slice(TAIL);
    let mut data = Gemini::new("fixture").whole_owned(data).unwrap();
    data.push(b' ');
    assert!(matches!(
        Gemini::new("fixture").whole_owned(data),
        Err(Error::Limit)
    ));
}

#[test]
fn sse_record_limit_accepts_exactly_64_mib() {
    use moepie_protocol::reply::Error;
    // Count the data prefix and internal line endings, excluding the final separator.
    for extra in [0, 1] {
        let mut codec = Gemini::new("fixture");
        let mut out = Vec::new();
        let head = b"data: [DONE]";
        codec.read(Some(head), &mut out).unwrap();
        let chunk = [b' '; 8192];
        for _ in 1..8192 {
            codec.read(Some(&chunk), &mut out).unwrap();
        }
        let tail = &chunk[head.len() - extra..];
        let result = codec
            .read(Some(tail), &mut out)
            .and_then(|_| codec.read(Some(b"\r\n\r\n"), &mut out));
        if extra == 0 {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(Error::Limit)));
        }
    }
}

fn check_image(data: &[u8]) {
    let payload = data.strip_prefix(HEAD).unwrap().strip_suffix(TAIL).unwrap();
    assert_eq!(payload.len(), SIZE);
    assert!(payload.iter().all(|&b| b == b'A'));
}
