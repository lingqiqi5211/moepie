use super::*;
use moepie_protocol::{
    Protocol::*,
    request::{TextOnly, text_only},
};
#[test]
fn wire_examples_from_image_input() {
    for mime in ["application/pdf", "audio/wav", "image/png", ""] {
        let source = json!({"contents":[{"role":"user","parts":[{"text":"read this"},{"fileData":{"mimeType":mime,"fileUri":"gs://bucket/file"}}]}]});
        assert_eq!(
            text_only(Gemini, &serde_json::to_vec(&source).unwrap()),
            if mime == "image/png" || mime.is_empty() {
                TextOnly::Current
            } else {
                TextOnly::Original
            }
        );
    }
    for (protocol, source, path, expected) in [
        (
            Messages,
            json!({"messages":[{"role":"user","content":[{"type":"tool_result","content":[{"type":"image"}]}]}]}),
            "/messages/0/content/0/content/0",
            json!({"type":"text","text":OMIT}),
        ),
        (
            Gemini,
            json!({"contents":[{"parts":[{"functionResponse":{"parts":[{"inlineData":{"mimeType":"image/png"}}]}}]}]}),
            "/contents/0/parts/0/functionResponse/parts/0",
            json!({"text":OMIT}),
        ),
        (
            Responses,
            json!({"input":[{"type":"custom_tool_call_output","output":[{"type":"input_image","file_id":"f"}]}]}),
            "/input/0/output/0",
            json!({"type":"input_text","text":OMIT}),
        ),
        (
            Responses,
            json!({"input":[{"type":"function_call_output","output":[{"type":"input_image","file_id":"f"}]}]}),
            "/input/0/output/0",
            json!({"type":"input_text","text":OMIT}),
        ),
    ] {
        let TextOnly::Omitted(body) = text_only(protocol, &serde_json::to_vec(&source).unwrap())
        else {
            panic!("{source}")
        };
        let edited: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(edited.pointer(path), Some(&expected));
    }
    assert_eq!(
        text_only(
            Chat,
            br#"{"messages":[{"content":[{"type":"image_url"}]}]}"#
        ),
        TextOnly::Current
    );
}
const OMIT: &str = "[Image omitted: this model accepts text only.]";
#[tokio::test]
async fn only_text_lanes_omit_old_images() {
    let r = Rig::new(&[QUOTA, QUOTA, OK]).await;
    let picture = json!({"type":"image_url","image_url":{"url":"data:image/png;base64,aGVsbG8="}});
    let input = json!({"model":"room","messages":[{"role":"user","content":[picture]},{"role":"assistant","content":"seen"},{"role":"user","content":"go on"}],"extension":{"image_url":42}});
    let reply = r.post(CHAT, input).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(r.keys(), ["a1", "a2", "b1"]);
    let seen = r.seen.lock().unwrap();
    for (_, body) in &seen[..2] {
        assert_eq!(body["messages"][0]["content"], OMIT, "{body}");
        assert_eq!(body["extension"]["image_url"], 42);
    }
    assert_eq!(seen[2].1["messages"][0]["content"][0], picture);
}
#[tokio::test]
async fn tool_images_are_not_a_current_user_picture() {
    let r = Rig::new(&[OK]).await;
    let input = json!({"model":"room","messages":[{"role":"user","content":"look"},{"role":"assistant","tool_calls":[{"id":"x","type":"function","function":{"name":"see","arguments":"{}"}}]},{"role":"tool","tool_call_id":"x","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,aGVsbG8="}}]}]});
    let reply = r.post(CHAT, input).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(r.keys(), ["a1"]);
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen[0].1["messages"][2]["content"], OMIT, "{}", seen[0].1);
}
