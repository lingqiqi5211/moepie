//! Real HTTP and the reopened ledger. Fixture counts are inclusive on Chat,
//! Responses and Gemini, exclusive on Messages and in each stored record.
use super::*;
use moepie_core::{
    pricing::{Price, PriceLookup, Rates, Tier},
    usage::Record,
};
use moepie_protocol::Protocol::{self, *};

struct Tariff;
impl PriceLookup for Tariff {
    fn price(&self, _: &str, _: &str, _: jiff::Timestamp) -> Option<Price> {
        let base = Rates {
            input: 10.,
            output: 20.,
            cache_read: 1.,
            cache_write: 12.,
            cache_write_1h: 25.,
        };
        Some(Price {
            base,
            tiers: vec![Tier {
                above: 200_000,
                rates: Rates { input: 30., ..base },
            }],
            ..Price::default()
        })
    }
}

pub(super) fn amount(row: &Record, micros: u32) {
    assert_eq!(row.cost, None);
    assert_eq!(
        row.charge(&Tariff).unwrap().cost_usd,
        Some(f64::from(micros) / 1e6)
    );
}

pub(super) fn counts(r: &Record) -> (i64, i64, i64, i64, i64) {
    (
        r.input,
        r.output,
        r.cache_read,
        r.cache_write,
        r.input + r.cache_read + r.cache_write,
    )
}

pub(super) async fn records(r: &Rig) -> Vec<Record> {
    r.gateway.services().shutdown().await.unwrap();
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let page = ledger
        .requests(&Default::default(), &Default::default())
        .unwrap();
    ledger.close().unwrap();
    page.items.into_iter().map(|row| row.record).collect()
}

const PAID: Step = (
    400,
    r#"{"error":{"code":"content_filter","message":"filtered"},"usage":{"prompt_tokens":11,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":6,"cache_write_tokens":2}}}"#,
);
const CHAT_OK: &str = r#"{"id":"answer","model":"m","choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":185670,"completion_tokens":2240,"prompt_tokens_details":{"cached_tokens":181266,"cache_write_tokens":4400}}}"#;
const CHAT_STREAM: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":185670,\"completion_tokens\":2240,\"prompt_tokens_details\":{\"cached_tokens\":181266,\"cache_write_tokens\":4400}}}\n\n",
    "data: [DONE]\n\n"
);

fn payloads(text: &str, stream: bool) -> Vec<Value> {
    if !stream {
        return vec![serde_json::from_str(text).unwrap()];
    }
    text.lines()
        .filter_map(|line| line.strip_prefix("data:").map(str::trim))
        .filter(|s| *s != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

#[tokio::test]
async fn cached_chat_handoff_charges_two_calls_and_preserves_the_prompt() {
    for (stream, answer) in [(false, CHAT_OK), (true, CHAT_STREAM)] {
        let r = Rig::configured(&[PAID, (200, answer)], |_| {}, true).await;
        let mut ask = request("team");
        ask["stream"] = stream.into();
        let response = r.post(CHAT, ask).await;
        assert_eq!(response.status(), 200);
        let frames = payloads(&response.text().await.unwrap(), stream);
        assert_eq!(frames.last().unwrap()["usage"]["prompt_tokens"], 185670);
        assert_eq!(r.keys(), ["a1", "a2"]);
        let rows = records(&r).await;
        assert_eq!(rows.len(), 2);
        let paid = rows.iter().find(|row| row.handed_on).unwrap();
        let last = rows.iter().find(|row| !row.handed_on).unwrap();
        assert_eq!(counts(paid), (3, 3, 6, 2, 11));
        assert_eq!(counts(last), (4, 2240, 181266, 4400, 185670));
        amount(paid, 120);
        amount(last, 278906);
        assert_eq!(
            (paid.status, last.status, paid.tries, last.tries),
            (400, 200, 1, 2)
        );
        assert_eq!(paid.route_id, last.route_id);
        assert_ne!(paid.provider_key_id, last.provider_key_id);
    }
}

const MESSAGES_JSON: &str = r#"{"type":"message","model":"m","role":"assistant","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":6,"cache_read_input_tokens":8,"cache_creation_input_tokens":4,"cache_creation":{"ephemeral_1h_input_tokens":3,"ephemeral_5m_input_tokens":1}}}"#;
const MESSAGES_SSE: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg\",\"model\":\"m\",\"usage\":{\"input_tokens\":5,\"cache_read_input_tokens\":8,\"cache_creation_input_tokens\":4,\"cache_creation\":{\"ephemeral_1h_input_tokens\":3,\"ephemeral_5m_input_tokens\":1}}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":6}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n"
);
const RESPONSES_JSON: &str = r#"{"object":"response","id":"resp_1","model":"m","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],"usage":{"input_tokens":23,"output_tokens":7,"input_tokens_details":{"cached_tokens":12,"cache_write_tokens":2},"output_tokens_details":{"reasoning_tokens":3}}}"#;
const RESPONSES_SSE: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":23,\"output_tokens\":7,\"input_tokens_details\":{\"cached_tokens\":12,\"cache_write_tokens\":2},\"output_tokens_details\":{\"reasoning_tokens\":3}}}}\n\n"
);
const GEMINI_JSON: &str = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":31,"cachedContentTokenCount":20,"candidatesTokenCount":4,"thoughtsTokenCount":2}}"#;
const GEMINI_SSE: &str = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":31,\"cachedContentTokenCount\":20,\"candidatesTokenCount\":4,\"thoughtsTokenCount\":2}}\n\n";

async fn native(wire: Protocol, stream: bool, answer: &'static str) -> Record {
    let r = Rig::configured(
        &[(200, answer)],
        |p| {
            let e = &mut p[1].endpoints;
            match wire {
                Messages => e.anthropic = e.chat.take(),
                Responses => e.responses = e.chat.take(),
                Gemini => e.gemini = e.chat.take(),
                Chat => unreachable!(),
            }
        },
        true,
    )
    .await;
    let (path, body) = match wire {
        Messages => (
            "/v1/messages",
            json!({"model":"b/m","max_tokens":128,"stream":stream,"messages":[{"role":"user","content":"hi"}]}),
        ),
        Responses => (
            "/v1/responses",
            json!({"model":"b/m","stream":stream,"input":"hi"}),
        ),
        Gemini => (
            if stream {
                "/v1beta/models/b/m:streamGenerateContent?alt=sse"
            } else {
                "/v1beta/models/b/m:generateContent"
            },
            json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
        ),
        Chat => unreachable!(),
    };
    let response = r.post(path, body).await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 200, "{path} {text}");
    assert!(text.contains("ok"), "{path} {text}");
    assert_eq!(text.contains("data:"), stream);
    assert_eq!(r.keys(), ["b1"]);
    let mut rows = records(&r).await;
    assert_eq!(rows.len(), 1);
    rows.pop().unwrap()
}

#[tokio::test]
async fn native_cache_counts_keep_hourly_writes_and_reasoning_inside_their_totals() {
    for stream in [false, true] {
        let m = native(
            Messages,
            stream,
            if stream { MESSAGES_SSE } else { MESSAGES_JSON },
        )
        .await;
        assert_eq!(counts(&m), (5, 6, 8, 4, 17));
        assert_eq!(m.cache_write_1h, 3);
        amount(&m, 265);
        let r = native(
            Responses,
            stream,
            if stream {
                RESPONSES_SSE
            } else {
                RESPONSES_JSON
            },
        )
        .await;
        assert_eq!(counts(&r), (9, 7, 12, 2, 23));
        assert_eq!(r.reasoning, 3);
        amount(&r, 266);
        let g = native(
            Gemini,
            stream,
            if stream { GEMINI_SSE } else { GEMINI_JSON },
        )
        .await;
        assert_eq!(counts(&g), (11, 6, 20, 0, 31));
        assert_eq!(g.reasoning, 2);
        amount(&g, 250);
    }
}
