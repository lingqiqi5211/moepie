//! Run one case per process to measure the high water mark without reusing a heap.
use super::*;
use moepie_protocol::quirks::{
    Rules,
    codex::{Account, InputMode, Target, prepare_input},
};

fn parallelism() -> usize {
    std::env::var("MOEPIE_TEST_PARALLEL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1usize)
        .clamp(1, 4)
}

#[test]
#[ignore = "measure process peak independently"]
fn long_session() {
    let text = "x".repeat(4096);
    let items: Vec<_> = (0..1024)
        .map(|i| json!({"type":"message","role":"user","id":format!("msg_{i}"),"content":text}))
        .collect();
    let body = serde_json::to_vec(&json!({"model":"m","input":items})).unwrap();
    drop(items);
    let n = parallelism();
    let start = std::sync::Barrier::new(n);
    let plain = std::env::var_os("MOEPIE_TEST_PLAIN").is_some();
    std::thread::scope(|s| {
        for _ in 0..n {
            s.spawn(|| {
                let b = body.clone();
                start.wait();
                if plain {
                    assert_eq!(b, body);
                    return;
                }
                for host in ["chatgpt.com", "api.openai.com"] {
                    let target = Target {
                        rules: Rules::new(host, "", "m"),
                        account: Account::None,
                    };
                    let b = target.for_vendor(b.clone(), Default::default()).unwrap();
                    let b = target.ids(b, false);
                    let out = prepare_input(b, InputMode::Native, None);
                    assert!(out.body == body, "{host} changed valid history");
                }
            });
        }
    });
}

pub(super) fn large_reply() -> Response {
    let body =
        OK.1.replace("\"ok\"", &format!("\"{}\"", "a".repeat(7 << 20)));
    ([("content-type", "application/json")], body).into_response()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measure process peak independently"]
async fn large_replies() {
    let n = parallelism();
    let r = Rig::configured(&vec![(2, ""); n], |_| {}, true).await;
    futures_util::future::join_all((0..n).map(|_| async {
        let mut response = r.post(CHAT, request("a/m")).await;
        let mut bytes = 0;
        while let Some(chunk) = response.chunk().await.unwrap() {
            bytes += chunk.len();
        }
        assert!(bytes > 7 << 20);
    }))
    .await;
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let totals = db.totals(&Default::default()).unwrap();
    assert_eq!(totals.input, n as i64 * 8);
    db.close().unwrap();
}
