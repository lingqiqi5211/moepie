use super::*;
use moepie_gateway::codex::host::Loopback;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn antigravity_acp_routes_through_the_matching_seat_and_stops_when_disabled() {
    let s = TestSandbox::new();
    let token = Service::initialize_with(&s, |p| {
        *p = moepie_core::accounts::antigravity::provider();
        p.models.push("saved-1".into());
        p.accounts = serde_json::from_value(json!({"defaultMode":"acp"})).unwrap();
    });
    fs::write(s.path("fixture.ts"), include_bytes!("serving.ts")).unwrap();
    fs::write(
        s.path("plugins.json"),
        json!({"plugins":[{
            "spec": s.path("fixture.ts"), "options": {"id":"agy-cli", "version":1},
        }]})
        .to_string(),
    )
    .unwrap();
    fs::write(s.path("plugin-auth.json"), json!({
        "agy-cli":{"type":"api", "accountId":"Seat@example.invalid", "key":"synthetic-saved"},
        "agy-cli#other":{"type":"api", "accountId":"other@example.invalid", "key":"synthetic-other"},
    }).to_string()).unwrap();
    let mut logins = json!([{
        "id":"fixture-antigravity", "user":"seat@example.invalid", "agent":"antigravity", "on":true,
        "agyUnified":json!({"unified":true, "id_token_email":"seat@example.invalid",
            "token":{"access_token":"synthetic-google", "refresh_token":"synthetic-refresh", "expiry":"2100-01-01T00:00:00Z"}
        }).to_string(),
    }]);
    let write_logins = |value: &Value| {
        write_atomic(
            &s.path("logins.json"),
            value.to_string().as_bytes(),
            Access::Private,
        )
        .unwrap();
    };
    write_logins(&logins);
    let hits = Arc::new(AtomicUsize::new(0));
    let calls = hits.clone();
    let (upstream, vendor) = listen(Router::new().fallback(move || {
        let calls = calls.clone();
        async move {
            calls.fetch_add(1, Ordering::Relaxed);
            axum::http::StatusCode::BAD_GATEWAY
        }
    }))
    .await;
    let endpoint = upstream.strip_prefix("http://").unwrap().parse().unwrap();
    let runtime = Runtime::open(s.home(), Arc::new(SystemClock))
        .unwrap()
        .with_google_fixture(Loopback::new(endpoint).unwrap());
    let service = Service::serve(&s, token, runtime).await;
    let ask = || {
        client().post(format!("{}/chat/completions", service.base))
        .header("x-api-key", &service.token).json(&json!({
            "model":"antigravity/saved-1", "messages":[{"role":"user","content":"fixture prompt"}],
        }))
    };
    // Wait for publication independently of the dispatch assertion. A wrong
    // seat cannot serve saved-1 and must fail the first request immediately.
    let primary = seat(&service, "agy-cli", "Seat@example.invalid").await;
    let other = seat(&service, "agy-cli", "other@example.invalid").await;
    assert_ne!(primary, other);
    let reply = ask().send().await.unwrap();
    let status = reply.status();
    let answer = reply.json::<Value>().await.unwrap();
    assert!(
        status.is_success(),
        "ACP seat selection failed: {status} {answer}"
    );
    assert_eq!(answer["choices"][0]["message"]["content"], "saved-1");
    logins[0]["on"] = json!(false);
    write_logins(&logins);
    service.runtime.reload().unwrap();
    let disabled = ask().send().await.unwrap();
    assert!(!disabled.status().is_success());
    assert_eq!(hits.load(Ordering::Relaxed), 0);
    service.close().await;
    vendor.abort();
    let _ = vendor.await;
}

// Either plugin seat can serve the same model. The reply and call log identify
// the seat even if the gateway would otherwise report a successful completion.
const MARKED_PLUGIN: &str = r#"
import { appendFileSync } from 'node:fs';
import { join } from 'node:path';
export default function ({ directory }, { baseURL }) {
  const id = 'agy-cli';
  const seats = new Map([['synthetic-primary', 'primary'], ['synthetic-secondary', 'secondary']]);
  return {
    config(c) { c.provider[id] = { npm: '@ai-sdk/openai-compatible', api: baseURL }; },
    provider: { id, models() { return { 'shared-model': { name: 'Shared model' } }; } },
    auth: {
      provider: id,
      methods: [{ type: 'api' }],
      async loader(get) {
        return { baseURL, apiKey: (await get()).key, async fetch(_, request) {
          const { key } = await get();
          const seat = seats.get(key) ?? 'unexpected';
          appendFileSync(join(directory, 'agy-calls.txt'), seat + '\n');
          const { model } = JSON.parse(String(request.body));
          return Response.json({ model, choices: [
            { index: 0, message: { role: 'assistant', content: seat }, finish_reason: 'stop' },
          ] });
        } };
      },
    },
  };
}
"#;

struct MarkedReply {
    status: reqwest::StatusCode,
    body: Value,
    plugin_calls: Option<String>,
    http_calls: usize,
}

async fn ask_marked_seats(primary: &str, secondary: &str) -> MarkedReply {
    let s = TestSandbox::new();
    let token = Service::initialize_with(&s, |p| {
        *p = moepie_core::accounts::antigravity::provider();
        p.models.push("shared-model".into());
        p.accounts = serde_json::from_value(json!({"defaultMode":"acp"})).unwrap();
    });
    fs::write(s.path("fixture.ts"), MARKED_PLUGIN).unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let calls = hits.clone();
    let (upstream, vendor) = listen(Router::new().fallback(move || {
        let calls = calls.clone();
        async move {
            calls.fetch_add(1, Ordering::Relaxed);
            axum::http::StatusCode::BAD_GATEWAY
        }
    }))
    .await;
    for (path, value) in [
        (
            "plugins.json",
            json!({"plugins":[{"spec": s.path("fixture.ts"),
                "options":{"baseURL":format!("{upstream}/v1")}}]}),
        ),
        (
            "plugin-auth.json",
            json!({
                "agy-cli": {"type":"api", "accountId":primary, "key":"synthetic-primary",
                    "__moepieSeat":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"},
                "agy-cli#second": {"type":"api", "accountId":secondary, "key":"synthetic-secondary",
                    "__moepieSeat":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeef"},
            }),
        ),
        (
            "logins.json",
            json!([{
                "id":"fixture-antigravity", "user":"seat@example.invalid", "agent":"antigravity", "on":true,
                "agyUnified":json!({"unified":true, "id_token_email":"seat@example.invalid",
                    "token":{"access_token":"synthetic-google", "refresh_token":"synthetic-refresh", "expiry":"2100-01-01T00:00:00Z"}
                }).to_string(),
            }]),
        ),
    ] {
        write_atomic(&s.path(path), value.to_string().as_bytes(), Access::Private).unwrap();
    }
    let endpoint = upstream.strip_prefix("http://").unwrap().parse().unwrap();
    let runtime = Runtime::open(s.home(), Arc::new(SystemClock))
        .unwrap()
        .with_google_fixture(Loopback::new(endpoint).unwrap());
    let service = Service::serve(&s, token, runtime).await;
    // Wait for Bun publication even if the gateway rejects the account pool.
    timeout(Duration::from_secs(15), async {
        while service
            .runtime
            .pin()
            .generation
            .catalog
            .listing("agy-cli")
            .is_none()
        {
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("agy-cli catalog did not publish");
    let response = client()
        .post(format!("{}/chat/completions", service.base))
        .header("x-api-key", &service.token)
        .json(&json!({"model":"antigravity/shared-model", "messages":[{"role":"user","content":"fixture prompt"}]}))
        .send().await.unwrap();
    let status = response.status();
    let body = response.json().await.unwrap();
    service.close().await;
    vendor.abort();
    assert!(vendor.await.unwrap_err().is_cancelled());
    let plugin_calls = match fs::read_to_string(s.path("agy-calls.txt")) {
        Ok(calls) => Some(calls),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("cannot read agy-cli fixture calls: {error}"),
    };
    MarkedReply {
        status,
        body,
        plugin_calls,
        http_calls: hits.load(Ordering::Relaxed),
    }
}

#[tokio::test]
async fn antigravity_acp_matches_the_email_of_a_marked_plugin_seat() {
    let reply = ask_marked_seats("other@example.invalid", " Seat@example.invalid ").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.body["choices"][0]["message"]["content"], "secondary");
    assert_eq!(reply.plugin_calls.as_deref(), Some("secondary\n"));
    assert_eq!(reply.http_calls, 0);
}

#[tokio::test]
async fn antigravity_acp_refuses_missing_and_ambiguous_marked_emails() {
    for (primary, secondary) in [
        ("other@example.invalid", "another@example.invalid"),
        ("Seat@example.invalid", " seat@example.invalid "),
    ] {
        let reply = ask_marked_seats(primary, secondary).await;
        assert_eq!(reply.status, 503, "{primary}, {secondary}: {}", reply.body);
        assert_eq!(reply.body["error"]["message"], "no route available");
        assert_eq!(reply.plugin_calls, None);
        assert_eq!(reply.http_calls, 0);
    }
}
