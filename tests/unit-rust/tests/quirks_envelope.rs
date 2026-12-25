use moepie_protocol::quirks::Rules;
use serde_json::{Value, json};

#[test]
fn zhipu_maps_only_failed_small_json() {
    for host in ["api.z.ai", "open.bigmodel.cn"] {
        let e = Rules::new(host, "", "m").envelope().unwrap();
        assert_eq!(e.limit(200, "Application/Json"), Some(65536));
        assert_eq!(e.limit(400, "application/json"), None);
        assert_eq!(e.limit(201, "text/event-stream;json"), None);
        for (code, status) in [
            (1000, 401),
            (1005, 401),
            (1113, 429),
            (1210, 400),
            (1220, 403),
            (1229, 400),
            (1261, 400),
            (1301, 400),
            (1302, 429),
            (1399, 429),
            (1400, 502),
        ] {
            let (got, body) = e
                .unwrap(
                    200,
                    json!({"success":false,"code":code.to_string(),"msg":" why "})
                        .to_string()
                        .as_bytes(),
                )
                .unwrap();
            assert_eq!(got, status);
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"error":{"message":"why","code":code.to_string()}})
            );
        }
        for body in [
            r#"{"success":false}"#,
            r#"{"code":1000}"#,
            r#"{"success":true,"code":1000}"#,
        ] {
            assert!(e.unwrap(200, body.as_bytes()).is_none());
        }
    }
    assert!(Rules::new("badapi.z.ai", "", "glm-5").envelope().is_none());
}
#[test]
fn cline_preserves_raw_data_or_reports_its_own_message() {
    let e = Rules::new("api.cline.bot", "", "m").envelope().unwrap();
    assert_eq!(
        e.unwrap(200, br#"{"success":true,"data":{ "n":1.00 }}"#),
        Some((200, br#"{ "n":1.00 }"#.to_vec()))
    );
    assert!(e.unwrap(200, br#"{"success":true,"data":[]}"#).is_none());
    assert!(
        Rules::new("api.cline.bot.example", "", "m")
            .envelope()
            .is_none()
    );
    assert_eq!(e.limit(200, "text/event-stream;json"), None);
    for (value, message) in [
        (json!({"success":false,"message":"fallback"}), "fallback"),
        (json!({"success":false}), "Cline request failed"),
    ] {
        let (status, bytes) = e.unwrap(200, value.to_string().as_bytes()).unwrap();
        assert_eq!(status, 502);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"error":{"message":message}})
        );
    }
    for error in [json!("denied"), json!({"message":"denied"})] {
        for (input, out) in [(200, 502), (429, 429)] {
            let (status, body) = e
                .unwrap(
                    input,
                    json!({"success":false,"error":error,"message":"other"})
                        .to_string()
                        .as_bytes(),
                )
                .unwrap();
            assert_eq!(status, out);
            assert_eq!(body, br#"{"error":{"message":"denied"}}"#);
        }
    }
}
