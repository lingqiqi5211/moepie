use super::*;
use moepie_core::routes::groups::GroupFile;

fn groups(h: &TestSandbox, cfg: Value) {
    let f = GroupFile::open(&h.home().join("v2/groups.json")).unwrap();
    f.replace(
        &f.snapshot().revision(),
        serde_json::from_value(cfg).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn gemini_uses_visible_ids_once() {
    for off in [true, false] {
        let h = shared();
        let peer = socket().await;
        providers(&h, address(&peer));
        groups(
            &h,
            json!({"noAutoGroups":off,"groups":[{"id":"left","name":"Left","members":["visible/m"]},{"id":"right","name":"Right","members":["secretprovider/m"]}]}),
        );
        let s = TestServer::start(&h, environment()).await;
        restricted(&s);
        for held in [false, true] {
            let get = |path| {
                if held {
                    s.remote(path).bearer_auth(KEY)
                } else {
                    s.request(Method::GET, path)
                }
            };
            let open = reply(get("/v1/models"), 200).await;
            let google = reply(get("/v1beta/models"), 200).await;
            let expected: Vec<_> = open["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| format!("models/{}", e["id"].as_str().unwrap()))
                .collect();
            let mut ids = std::collections::BTreeSet::new();
            for m in google["models"].as_array().unwrap() {
                let id = m["name"].as_str().unwrap();
                // A real auto group keeps its public ID. Never synthesize another.
                assert!(!id.starts_with("models/auto/") || id == "models/auto/m");
                assert!(ids.insert(id.to_owned()));
                assert!(!m["displayName"].as_str().unwrap().is_empty());
                if id == "models/group/left" {
                    assert_eq!(m["displayName"], "Left");
                }
            }
            assert!(ids.contains("models/group/left"));
            assert_eq!(ids.contains("models/group/right"), !held);
            assert_eq!(ids.contains("models/auto/m"), !off && !held);
            assert_eq!(ids, expected.into_iter().collect());
        }
        s.end().await;
    }
}
