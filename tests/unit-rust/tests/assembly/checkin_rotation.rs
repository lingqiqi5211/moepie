use super::*;

const OAUTH: &str = r#"
import {existsSync} from 'node:fs';
const armed = () => existsSync(new URL('arm-refresh', import.meta.url));
export default ({ client }) => ({
  provider: { id: 'checkin-fixture', models(_, {auth}) {
    if (auth?.type !== 'oauth') return { second: {} };
    return { [auth.access === 'synthetic-before' ? 'before' :
      auth.access === 'synthetic-renewed' ? 'renewed' : 'replacement']: {} };
  } },
  auth: {
    provider: 'checkin-fixture', methods: [{type:'oauth'}],
    get refreshLead() { return armed() ? 86400000 : 0; },
    refresh() { return {access: 'synthetic-renewed', expires: Date.now() + 172800000}; },
    async checkin(get) {
      const auth = await get();
      if (!armed()) {
        const uid = existsSync(new URL('switch-uid', import.meta.url)) ? 'new-owner' : auth.uid;
        await client.auth.set({id:'checkin-fixture', body: {...auth, uid, access:'synthetic-renewed'}});
      }
      if ((await get()).access !== 'synthetic-renewed') throw new Error('rotation missing');
      const peer = await Bun.file(new URL('checkin-peer', import.meta.url)).text();
      return await (await fetch(new URL('/renewed', peer))).json();
    },
  },
});
"#;

async fn listed(server: &TestServer, model: &str) {
    wall(async {
        loop {
            let frame = server.runtime.pin();
            if frame
                .generation
                .catalog
                .listing(PROVIDER)
                .is_some_and(|rows| rows.exposed.iter().any(|entry| entry.original == model))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[derive(Clone, Copy)]
enum Change {
    Refresh,
    Save,
    Replace,
    OtherUid,
}

async fn exercise(change: Change) {
    let h = home(GatewaySettings::default());
    let peer = socket().await;
    let clock = Arc::new(ManualClock::at("2026-10-21T01:00:00Z"));
    let runtime = runtime(&h, address(&peer), clock);
    fs::write(h.path("checkin-fixture.mjs"), OAUTH).unwrap();
    let expiry = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 3_600_000;
    let mut saved = json!({
        "checkin-fixture":{"type":"oauth", "access":"synthetic-before", "refresh":"synthetic-renewal",
            "accountId":"north", "uid":"same-owner", "expires":expiry},
        "checkin-fixture#b":{"type":"api", "key":"checkin-test-b"}
    });
    write_json(&h, "plugin-auth.json", saved.clone());
    let server = wall(TestServer::start_runtime(runtime, environment())).await;
    let checked = AssertUnwindSafe(async {
        published(&server).await;
        listed(&server, "before").await;
        if matches!(change, Change::Refresh) {
            fs::write(h.path("arm-refresh"), b"1").unwrap();
        } else if matches!(change, Change::OtherUid) {
            fs::write(h.path("switch-uid"), b"1").unwrap();
        }
        let (result, ()) = tokio::join!(wall(server.control.local_checkin(key("a"))), async {
            let stream = receive(&peer, "/renewed").await;
            // Do not release the reward until the serving generation contains
            // the new revision. A successful write alone isn't a publication.
            listed(&server, "renewed").await;
            if matches!(change, Change::Replace) {
                let row = &mut saved[PROVIDER];
                row["access"] = json!("synthetic-other");
                row["__moepieSeat"] = json!("aaaaaaaa-0000-0000-0000-000000000001");
                write_json(&h, "plugin-auth.json", saved);
                listed(&server, "replacement").await;
            }
            claimed(stream).await;
        });
        if matches!(change, Change::Replace | Change::OtherUid) {
            assert!(matches!(
                result,
                Err(CheckinError::Changed | CheckinError::Unconfirmed)
            ));
            assert!(!h.path("v2/checkins.json").exists());
        } else {
            let CheckinResult::Asked(row) = result.unwrap() else {
                panic!("missing reward")
            };
            row.saved.unwrap();
            assert_eq!(row.reading.record.answer.credit, 11.0);
            let saved = fs::read_to_string(h.path("v2/checkins.json")).unwrap();
            assert!(saved.contains("\"claimed\"") && !saved.contains("synthetic-"));
            assert!(!saved.contains("rotatedBinding") && !saved.contains("same-owner"));
            assert!(matches!(
                wall(server.control.local_checkin(key("a"))).await,
                Ok(CheckinResult::Cached(_))
            ));
        }
        assert!(peer.accept().now_or_never().is_none());
    })
    .catch_unwind()
    .await;
    wall(server.end()).await;
    if let Err(err) = checked {
        std::panic::resume_unwind(err);
    }
}

#[tokio::test]
async fn f1c_r4_checkin_keeps_the_reward_after_automatic_oauth_refresh() {
    exercise(Change::Refresh).await;
}

#[tokio::test]
async fn f1c_r4_checkin_keeps_the_reward_after_the_hook_rotates_oauth() {
    exercise(Change::Save).await;
}

#[tokio::test]
async fn f1c_r4_checkin_rejects_a_reused_slot_with_the_same_display_name() {
    exercise(Change::Replace).await;
}

#[tokio::test]
async fn f1c_r4_checkin_rejects_a_changed_uid_on_the_same_legacy_slot() {
    exercise(Change::OtherUid).await;
}
