//! Route through the assembled listener across account reloads. Two providers
//! share an origin and only one may accept the fixture certificate.
use super::*;
use moepie_core::{
    accounts::{Discovery, Store},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use serde_json::{Value, json, value::to_raw_value};
use std::{fs, sync::atomic::Ordering};

#[path = "../support/tls_vendor.rs"]
mod tls_vendor;
use tls_vendor::{Vendor, opt_in};

const LOGIN: &str =
    r#"[{"agent":"pool","user":"North","on":true,"auth":{"token":"fixture-login"}}]"#;

fn configure(h: &TestSandbox, peer: &Vendor) {
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let mut pool = ProviderSettings::new("pool");
    pool.account_only = true;
    pool.models = vec!["m".into(), "excluded".into()];
    pool.accounts.insert(
        "accountModels".into(),
        to_raw_value(&json!({"north":["m"]})).unwrap(),
    );
    file.insert(pool).unwrap();
    for name in ["relay", "strict"] {
        let mut p = ProviderSettings::new(name);
        p.endpoints.chat = Some(peer.base.clone());
        p.options.patience_seconds = -1;
        p.add_keys(&["fixture-key"], None).unwrap();
        p.models.push("m".into());
        if name == "relay" {
            opt_in(&mut p);
        }
        file.insert(p).unwrap();
    }
}

async fn chat(server: &TestServer, model: &str, expected: u16) -> String {
    let response = server
        .request(Method::POST, CHAT)
        .json(&json!({"model":model,"messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert!(!text.contains("fixture-key") && !text.contains("fixture-login"));
    assert_eq!(status, expected, "{model}: {text}");
    text
}

#[tokio::test]
async fn account_reloads_preserve_provider_tls_isolation() {
    let h = home(Default::default());
    let path = h.path("logins.json");
    fs::write(&path, "damaged").unwrap();
    let peer = Vendor::start().await;
    configure(&h, &peer);
    let s = TestServer::start(&h, environment()).await;
    let listener = s.at();
    for (n, expected) in [Discovery::Unavailable, Discovery::Enabled, Discovery::Stale]
        .into_iter()
        .enumerate()
    {
        if n != 0 {
            fs::write(&path, if n == 1 { LOGIN } else { "damaged again" }).unwrap();
            s.runtime.reload().unwrap();
        }
        let frame = s.runtime.pin();
        let view = frame
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(
                &frame.generation.providers,
                moepie_core::clock::Timestamp::UNIX_EPOCH,
            )
            .unwrap();
        assert_eq!(view.discovery, expected);
        assert_eq!(s.at(), listener);
        let (status, reason) = if expected == Discovery::Unavailable {
            (503, "subscription account data unavailable")
        } else {
            (403, "own list of models leaves it out")
        };
        let body = chat(&s, "pool/excluded", status).await;
        assert!(body.contains(reason), "{body}");
        let reply: Value = serde_json::from_str(&chat(&s, "relay/m", 200).await).unwrap();
        assert_eq!(reply["choices"][0]["message"]["content"], "yes");
        assert_eq!(peer.requests.load(Ordering::SeqCst), n + 1);
        let opened = peer.accepts.load(Ordering::SeqCst);
        chat(&s, "strict/m", 502).await;
        assert!(peer.accepts.load(Ordering::SeqCst) > opened);
        assert_eq!(peer.requests.load(Ordering::SeqCst), n + 1);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "damaged again");
    s.end().await;
    peer.finish().await;
}
