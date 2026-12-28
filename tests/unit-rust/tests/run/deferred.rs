//! Keep native replies untouched. Only generated protocol replies omit private
//! counters. The billing and trace inputs come from the same held response.
use super::{
    cases::route,
    counts::{amount, counts, records},
    *,
};

const WHOLE: &str = r#"{"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":185670,"completion_tokens":2240,"prompt_tokens_details":{"cached_tokens":181266,"cache_write_tokens":4400},"magpie_deferred":{"prompt_tokens":181270,"completion_tokens":1913,"cached_tokens":177533,"cache_write_tokens":3735}}}"#;
const STREAM: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}],\"usage\":{\"magpie_deferred\":{\"prompt_tokens\":23}}}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":185670,\"completion_tokens\":2240,\"prompt_tokens_details\":{\"cached_tokens\":181266,\"cache_write_tokens\":4400},\"magpie_deferred\":{\"prompt_tokens\":181270,\"completion_tokens\":1913,\"cached_tokens\":177533,\"cache_write_tokens\":3735}}}\n\n",
    "data: [DONE]\n\n"
);

#[tokio::test]
async fn one_bill_and_two_trace_tiers_final_snapshot_wins() {
    for (stream, answer) in [(false, WHOLE), (true, STREAM)] {
        let r = Rig::configured(&[(200, answer)], |_| {}, true).await;
        let mut ask = request("b/m");
        ask["stream"] = stream.into();
        let response = r.post(CHAT, ask).await;
        assert_eq!(response.status(), 200);
        let native = response.text().await.unwrap();
        assert!(native.contains("185670") && native.contains("magpie_deferred"));
        let rows = records(&r).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(counts(&rows[0]), (6, 4153, 358799, 8135, 366940));
        amount(&rows[0], 539659);
        assert_eq!(
            json!(route(&r).usage),
            json!([
                {"provider":"b","model":"m","in":2,"out":1913,"cache_read":177533,"cache_write":3735},
                {"provider":"b","model":"m","in":4,"out":2240,"cache_read":181266,"cache_write":4400}
            ])
        );
    }
}

const ONLY: Step = (
    400,
    r#"{"error":{"code":"content_filter","message":"filtered"},"usage":{"magpie_deferred":{"prompt_tokens":11,"completion_tokens":3,"cached_tokens":6,"cache_write_tokens":2}}}"#,
);
#[tokio::test]
async fn only_prior_usage_pays_the_handoff_once_but_empty_errors_pay_nothing() {
    for step in [ONLY, FILTER] {
        let paid = step == ONLY;
        let r = Rig::configured(&[step, OK], |_| {}, true).await;
        let response = r.post(CHAT, request("team")).await;
        assert_eq!(response.status(), 200);
        assert!(response.text().await.unwrap().contains("ok"));
        assert_eq!(r.keys(), ["a1", "a2"]);
        let rows = records(&r).await;
        let history = route(&r);
        assert_eq!(rows.len(), 1 + usize::from(paid));
        assert_eq!(history.usage.len(), rows.len());
        assert_eq!(history.tries.len(), 2);
        let success = rows.iter().find(|row| !row.handed_on).unwrap();
        assert_eq!(counts(success), (8, 2, 0, 0, 8));
        assert_eq!(
            json!(history.usage.last().unwrap()),
            json!({"provider":"a","model":"m","in":8,"out":2})
        );
        if paid {
            let failure = rows.iter().find(|row| row.handed_on).unwrap();
            assert_eq!(counts(failure), (3, 3, 6, 2, 11));
            assert_eq!(failure.status, 400);
            amount(failure, 120);
            assert_eq!(
                json!(history.usage[0]),
                json!({"provider":"a","model":"m","in":3,"out":3,"cache_read":6,"cache_write":2})
            );
        }
    }
}

const UNKNOWN: &str = r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":2,"magpie_cache_unknown":true,"magpie_deferred":{"prompt_tokens":11,"cached_tokens":11}}}"#;
const NO_HITS: &str = r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":2,"magpie_cache_unknown":true,"magpie_deferred":{"prompt_tokens":11}}}"#;
#[tokio::test]
async fn translated_usage_and_route_context_are_current_only_but_ledger_sees_all_hits() {
    for (body, hits) in [(UNKNOWN, 11), (NO_HITS, 0)] {
        let r = Rig::configured(&[(200, body)], |_| {}, true).await;
        let response = r
            .post("/v1/responses", json!({"model":"b/m","input":"hi"}))
            .await;
        assert_eq!(response.status(), 200);
        let reply = response.text().await.unwrap();
        assert!(!reply.contains("magpie_") && !reply.contains("cache_unknown"));
        let client: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(client["usage"]["input_tokens"], 12);
        assert_eq!(client["usage"]["output_tokens"], 2);
        let rows = records(&r).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(counts(&rows[0]), (23 - hits, 2, hits, 0, 23));
        assert_eq!(rows[0].cache_unknown, hits == 0);
        let tiers = route(&r).usage;
        assert_eq!(tiers.len(), 2);
        assert!(!tiers[0].cache_unknown);
        assert_eq!(tiers[0].cache_read, hits);
        assert_eq!(
            json!(tiers[1]),
            json!({"provider":"b","model":"m","in":12,"out":2,"cache_unknown":true})
        );
    }
}

#[tokio::test]
async fn cache_only_current_tier_is_omitted_but_billed() {
    const CACHE: &str = r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":8,"completion_tokens":0,"cached_tokens":8,"magpie_deferred":{"prompt_tokens":17,"cached_tokens":17}}}"#;
    let r = Rig::configured(&[(200, CACHE)], |_| {}, true).await;
    let response = r.post(CHAT, request("b/m")).await;
    assert_eq!(response.status(), 200);
    assert!(response.text().await.unwrap().contains("ok"));
    let rows = records(&r).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(counts(&rows[0]), (0, 0, 25, 0, 25));
    assert_eq!(
        json!(route(&r).usage),
        json!([{"provider":"b","model":"m","in":0,"out":0,"cache_read":17}])
    );
}
