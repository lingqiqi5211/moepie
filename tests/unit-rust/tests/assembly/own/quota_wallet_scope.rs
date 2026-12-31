use super::*;
use moepie_core::access::{AccountRef, Accounts};

#[tokio::test]
async fn f1b_unnamed_wallet_uses_private_ownership_without_exposing_old_mask() {
    let h = shared();
    let mut wallet = ProviderSettings::new("wallet");
    wallet.endpoints.chat = Some("http://127.0.0.1:1/v1".into());
    wallet.models.push("m".into());
    for (secret, label) in [
        ("qu4d-fixture-mask-9d2x", None),
        ("synthetic-team-first", Some("Team")),
        ("synthetic-team-second", Some("TEAM")),
    ] {
        wallet.add_key(secret, label.map(String::from)).unwrap();
    }
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(wallet.clone())
        .unwrap();
    let at = SystemClock.now().to_string();
    let card = |user, amount, forged| {
        json!({"at":at,"quota":{
            "provider":"wallet","user":user,"balance":amount,"pin":forged,"windows":[]
        }})
    };
    let pin = wallet.keys[0].legacy_fingerprint();
    let forged = format!("wallet/{pin}");
    let fixture = json!({
        "wallet/balance 1cf2588b0efdf095":card("qu4d…9d2x", "$11.00", "wallet/forged"),
        "wallet/balance 3fdeb22d09c0dfb9":card("Team", "$22.00", forged.as_str()),
        "wallet/balance 9ec2cb84d1332550":card("TEAM", "$33.00", forged.as_str())
    })
    .to_string();
    fs::write(h.path("quotas.json"), &fixture).unwrap();
    let server = TestServer::start(&h, environment()).await;
    let keys = server.control.keys();
    let caller = keys
        .add("synthetic wallet owner", NewKey::Custom(KEY))
        .unwrap();
    let edit = |change| {
        keys.edit(
            &caller.key.id,
            &keys.list().unwrap().revision,
            change,
            SystemClock.now(),
        )
        .unwrap()
    };
    let only = |i: usize| {
        let id = &wallet.keys[i].id;
        Edit::Accounts(
            Accounts::resolve(
                &[format!("wallet/{id}")],
                &[AccountRef {
                    provider: "wallet",
                    id,
                    label: "Fixture",
                }],
            )
            .unwrap(),
        )
    };
    edit(Edit::Quotas(true));
    edit(only(0));
    let received = server.remote(CARDS).bearer_auth(KEY).send().await.unwrap();
    let status = received.status();
    let body: Value = received.json().await.unwrap();
    edit(only(1));
    let same_name = server
        .remote(CARDS)
        .bearer_auth(KEY)
        .send()
        .await
        .unwrap()
        .status();
    server.end().await;
    assert_eq!(status.as_u16(), 200, "validated private wallet ownership");
    assert_eq!(
        same_name.as_u16(),
        403,
        "same name requires every account grant"
    );
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["balance"], "$11.00");
    assert_eq!(body["data"][0]["pin"], format!("wallet/{pin}"));
    assert!(body["data"][0].get("user").is_none());
    assert!(!body.to_string().contains("qu4d"));
    assert!(!body.to_string().contains("9d2x"));
    assert_eq!(fs::read_to_string(h.path("quotas.json")).unwrap(), fixture);
}
