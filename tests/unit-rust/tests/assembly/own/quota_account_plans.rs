use super::*;
use moepie_core::quotas::key::{account::Source, stepfun};

pub(super) fn cloud(base: &str, keyed: bool) -> ProviderSettings {
    let mut p = ProviderSettings::new("fixture");
    p.endpoints.chat = Some(base.into());
    p.models.push("m".into());
    p.add_keys(&["fixture-inference-key"], None).unwrap();
    if keyed {
        for (name, value) in [
            ("accessKeyID", "fixture-access-id"),
            ("secretAccessKey", "fixture-access-secret"),
        ] {
            p.accounts
                .insert(name.into(), serde_json::value::to_raw_value(value).unwrap());
        }
    }
    p
}

#[test]
fn f1b_cloud_account_requests_use_control_plane_and_tencent_team_cycles() {
    let now: Timestamp = "2026-12-30T00:05:00Z".parse().unwrap();
    for (path, action) in [
        ("/api/coding/v3", "GetCodingPlanUsage"),
        ("/api/plan/v3", "GetAFPUsage"),
    ] {
        let p = cloud(&format!("https://ark.cn-beijing.volces.com{path}"), true);
        let source = Source::of(&p).unwrap();
        let req = source.request(now, None).unwrap();
        assert_eq!(req.url().host_str(), Some("open.volcengineapi.com"));
        assert_eq!(
            req.url().query(),
            Some(&*format!("Action={action}&Version=2024-01-01"))
        );
        assert_eq!(req.headers()["x-date"], "20261230T000500Z");
        let auth = req.headers()["authorization"].to_str().unwrap();
        assert!(auth.starts_with(
            "HMAC-SHA256 Credential=fixture-access-id/20261230/cn-beijing/ark/request,"
        ));
        assert!(!auth.contains("fixture-access-secret"));
        assert!(!auth.contains("fixture-inference-key"));
        let body = if action == "GetAFPUsage" {
            json!({"Result":{"Tier":"Pro","AFPFiveHour":{"Used":2,"Quota":8,"ResetTime":999999999999999999u64}}})
        } else {
            json!({"Result":{"QuotaUsage":[{"Level":"session","Percent":25,"ResetTimestamp":999999999999999999u64}]}})
        };
        let card = source.ark_card(&body).unwrap();
        assert_eq!(card.windows[0].used, 25.);
        assert_eq!(card.windows[0].resets_at, None);
    }
    let p = cloud("https://tokenhub-intl.tencentmaas.com/plan/v3", true);
    let source = Source::of(&p).unwrap();
    let req = source.request(now, Some("team-a")).unwrap();
    assert_eq!(req.url().host_str(), Some("tokenhub.tencentcloudapi.com"));
    assert_eq!(req.headers()["x-tc-region"], "ap-singapore");
    assert_eq!(req.headers()["x-tc-action"], "DescribeTokenPlan");
    let result = json!({"Response":{"TokenPlanSet":[{"TeamId":"team-a","Name":"Alpha","ProductType":"enterprise-auto","PackageInfo":{"CycleQuota":50,"TotalUsed":10,"StartTime":"2026-12-01T00:00:00Z","CurrentCycle":1}},{"TeamId":"team-b","Name":"Beta"}]}});
    let teams = source.teams(&result).unwrap();
    assert_ne!(source.team_tag(&teams[0].id), source.team_tag(&teams[1].id));
    let row = source.team_card(&teams[0], None, true, now).unwrap();
    assert_eq!(row.user, "Alpha");
    assert_eq!(row.windows[0].unit, "tokens");
    assert_eq!(
        row.windows[0].resets_at,
        Some("2027-01-01T00:00:00Z".parse().unwrap())
    );
}

#[tokio::test]
async fn f1b_missing_cloud_credentials_and_legacy_stepfun_session_are_isolated() {
    let h = home(GatewaySettings::default());
    let p = cloud("https://ark.cn-beijing.volces.com/api/coding/v3", false);
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let session = json!({"ai":{"access":"a.eyJleHAiOjE4OTM0NTYwMDAsImFjdGl2YXRlZCI6dHJ1ZSwib2FzaXNfaWQiOiI0MiJ9.a","refresh":"synthetic-refresh","webId":"synthetic-web","account":"42"}});
    fs::write(h.path("stepfun-auth.json"), session.to_string()).unwrap();
    let saved = stepfun::Sessions::new(h.home(), Arc::new(SystemClock))
        .read("unnamed", "ai")
        .unwrap()
        .unwrap();
    assert!(!saved.expiring("2026-12-30T00:00:00Z".parse().unwrap()));
    let request = saved.request("ai", stepfun::WINDOWS).unwrap();
    assert_eq!(request.url().host_str(), Some("platform.stepfun.ai"));
    assert_eq!(request.headers()["oasis-appid"], "20700");
    let denial = saved.renewed(
        &json!({"accessToken":{"raw":"a.eyJhY3RpdmF0ZWQiOnRydWUsIm9hc2lzX2lkIjoiOTkifQ.a"}}),
    );
    assert!(matches!(
        denial,
        Err(moepie_core::quotas::Failure::Unauthorized)
    ));
    let server = TestServer::start(&h, environment()).await;
    let cards = reply(
        server.request(Method::POST, "/v1/magpie/quotas/refresh?provider=fixture"),
        200,
    )
    .await;
    server.end().await;
    let card = &cards["data"][0];
    assert_eq!(card["plan"], "Coding Plan");
    assert_eq!(card["needsAccessKey"], true);
    assert!(!cards.to_string().contains("fixture-inference-key"));
}
