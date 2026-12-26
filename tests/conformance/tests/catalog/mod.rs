use super::*;

pub(super) async fn shared(target: &Target, base: &str, cases: &mut Cases) {
    let g = target.catalog(base).await;
    let get = |path, agent: &str| g.get(path).header("user-agent", format!("{agent}/1"));
    let list = |agent| object(get("/v1/models", agent), 200, "client list");
    let plain = list("plain").await;
    assert_eq!(plain["data"][0]["id"], "group/work", "{plain}");
    assert_eq!(plain["data"][0]["magpie_label"], "m1 · routing group");
    assert_eq!(plain["data"][2]["magpie_label"], "m1");
    assert_eq!(list("mine").await["data"][1]["magpie_label"], "Mine");
    cases.record("model and routing group label collisions".into());
    assert!(plain["data"][0].get("native_endpoints").is_none());
    assert_eq!(plain["data"][2]["native_endpoints"], json!([CHAT]));
    let one = object(get("/v1/models/group/work", "plain"), 200, "group lookup").await;
    assert!(one.get("native_endpoints").is_none());
    cases.record("group has no native endpoints".into());
    let hidden = list("picker").await;
    assert_eq!(hidden["data"].as_array().unwrap().len(), 3, "{hidden}");
    assert!(
        !hidden["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "fake/m2")
    );
    let one = object(get("/v1/models/fake/m2", "picker"), 200, "hidden lookup").await;
    assert_eq!(one["id"], "fake/m2");
    cases.record("client hiding does not remove lookup".into());
    assert_eq!(
        object(get("/", "picker"), 200, "inventory").await["models"],
        4
    );
    for (agent, label) in [("byid", "group/work"), ("byname", "Routing group · m1")] {
        let view = list(agent).await;
        assert_eq!(view["data"][0]["display_name"], label, "{view}");
        let relay = object(
            get("/v1/models", agent).header("x-magpie-drawers", "1"),
            200,
            "relay",
        )
        .await;
        assert_eq!(relay["data"][0]["display_name"], "m1");
        assert_eq!(relay["data"][0]["magpie_label"], label);
    }
    cases.record("catalog size and client display names".into());
}
