use super::*;
use crate::{
    chat::{Ask, Purpose},
    translate::{Tools, receive},
};
use axum::body::{Bytes, to_bytes};
use moepie_protocol::textcalls::Names;

async fn relay(input: String, width: usize) -> Usage {
    let config = br#"{"providers":[{"id":"p","chat":"https://relay.example/v1","models":["m"]}]}"#;
    let catalog = moepie_core::providers::GatewayConfig::parse(config).unwrap();
    let provider = &std::sync::Arc::new(
        moepie_core::providers::Provider::selected(&catalog.providers.providers[0], None, None)
            .unwrap(),
    );
    let ask = Ask {
        protocol: Protocol::Chat,
        model: "p/m",
        body: b"{}",
        headers: &Default::default(),
        stream: input.starts_with("data:"),
        input: None,
        purpose: Purpose::Generate,
        beta: false,
        socket_caller: None,
    };
    let chunks: Vec<_> = input
        .as_bytes()
        .chunks(width)
        .map(|s| Ok::<_, std::io::Error>(Bytes::copy_from_slice(s)))
        .collect();
    let body = reqwest::Body::wrap_stream(futures_util::stream::iter(chunks));
    let response = axum::http::Response::new(body);
    let tools = Tools::Native(Names::native(Protocol::Chat, b"{}"));
    let reply = receive(
        response.into(),
        &ask,
        Protocol::Chat,
        (tools, Default::default(), None),
        provider,
    )
    .await
    .unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let done: Done = Box::new(move |usage, ended, served| {
        if usage.input.is_some() {
            assert_eq!(served, "m");
        }
        assert!(matches!(ended, Ended::Complete));
        assert!(tx.send(usage).is_ok());
    });
    let r = reply.write(provider, Some(done), None).await;
    assert_eq!(r.status(), 200);
    let bytes = to_bytes(r.into_body(), 10 << 20).await.unwrap();
    let expected = input.replace(r#""model":"m""#, r#""model":"p/m""#);
    assert!(bytes == expected.as_bytes());
    rx.await.unwrap()
}

#[tokio::test]
async fn large_chat_replies_report_usage_after_the_preview() {
    let raw = r#"{"choices":[{"message":{"content":"@"}}],"model":"m","usage":{"prompt_tokens":500,"completion_tokens":18000}}"#;
    for width in [1, 65536, 65537, 1 << 20] {
        let usage = relay(raw.replace('@', &"字".repeat(24000)), width).await;
        assert_eq!((usage.input, usage.output), (Some(500), Some(18000)));
    }
    let cap = crate::recall::WHOLE;
    for len in [cap, cap + 1] {
        let usage = relay(raw.replace('@', &"x".repeat(len - raw.len() + 1)), 65537).await;
        assert_eq!(usage.input, (len == cap).then_some(500));
    }
}

#[test]
fn wrapped_google_counts_nested_usage_and_model() {
    for sse in [false, true] {
        let done: Done = Box::new(|usage, ended, served| {
            assert!(matches!(ended, Ended::Complete));
            assert_eq!((usage.input, usage.output), (Some(8), Some(2)));
            assert_eq!(served, "inner");
        });
        let mut observed = Completion::new(Some(done), Protocol::Gemini, sse, None);
        let data = r#"{"response":{"modelVersion":"inner","usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":2,"totalTokenCount":10}}}"#;
        if sse {
            observed.observe(Some(format!("data: {data}\n\n").as_bytes()));
        } else {
            observed.observe(Some(data.as_bytes()));
        }
        observed.finish(Ended::Complete);
    }
}

#[test]
fn non_streaming_chat_does_not_charge_an_isolated_line_in_broken_json() {
    let done: Done = Box::new(|usage, ended, served| {
        assert!(served.is_empty());
        assert!(matches!(ended, Ended::Complete));
        assert_eq!(usage.input, None);
    });
    let mut observed = Completion::new(Some(done), Protocol::Chat, false, None);
    observed.observe(Some(b"{\n{\"usage\":{\"prompt_tokens\":13}}\n"));
    observed.finish(Ended::Complete);
}

#[tokio::test]
async fn native_chat_keeps_deferred_usage_once_across_fragments() {
    let raw = r#"{"model":"m","choices":[],"usage":{"prompt_tokens":0,"completion_tokens":0,"magpie_cache_unknown":true,"magpie_deferred":{"prompt_tokens":1148,"completion_tokens":50,"cached_tokens":1100}}}"#;
    for input in [
        raw.to_owned(),
        format!("data: {raw}\n\ndata: {raw}\n\ndata: [DONE]\n\n"),
    ] {
        for width in [1, input.len()] {
            let u = relay(input.clone(), width).await;
            assert_eq!((u.input, u.output), (Some(0), Some(0)));
            assert!(u.cache_not_counted());
            let d = u.deferred.unwrap();
            assert_eq!((d.input, d.output, d.cache_read), (1148, 50, 1100));
        }
    }
}

#[tokio::test]
async fn chat_usage_survives_adjacent_data_lines() {
    let data = r#"{"model":"m","choices":[],"usage":{"prompt_tokens":13,"completion_tokens":17}}"#;
    for sep in ["\n", "\r\n", "\n\n"] {
        let input = format!("data: {data}{sep}data: [DONE]\n\n");
        for width in [1, input.len()] {
            let usage = relay(input.clone(), width).await;
            assert_eq!((usage.input, usage.output), (Some(13), Some(17)));
        }
    }
}
