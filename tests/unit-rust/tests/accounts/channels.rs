use super::*;
use moepie_core::{
    gateway_settings::Inputs,
    routes::{Skip, groups::GroupFile},
};
use moepie_gateway::{
    live::Subscriptions,
    plan::{NoRoute, Plan},
};
use moepie_server::live::Runtime;

fn channel(id: &str, auto: bool) -> (TestSandbox, Arc<ManualClock>, Runtime) {
    let home = TestSandbox::new();
    Inputs::initialize(home.home(), Default::default()).unwrap();
    let file = ProviderFile::open(&home.path("v2/providers.json")).unwrap();
    let mut p = ProviderSettings::new(id);
    p.account_only = true;
    p.models.push("shared".into());
    p.accounts
        .insert("switchOnly".into(), to_raw_value(&true).unwrap());
    p.accounts.insert(
        "accountModes".into(),
        to_raw_value(&json!({"south":"proxy"})).unwrap(),
    );
    file.insert(p).unwrap();
    let mut k = ProviderSettings::new("keys");
    k.endpoints.chat = Some("http://127.0.0.1:1/v1".into());
    k.models.push("shared".into());
    k.add_keys(&["fixture"], None).unwrap();
    file.insert(k).unwrap();
    let groups = GroupFile::open(&home.path("v2/groups.json")).unwrap();
    groups
        .replace(
            &groups.snapshot().revision(),
            serde_json::from_value(json!({"noAutoGroups":!auto})).unwrap(),
        )
        .unwrap();
    let data = json!([{"agent":id,"user":"North","id":"a","on":true},
        {"agent":id,"user":"South","id":"b","offUntil":later().to_string()}]);
    fs::write(home.path("logins.json"), data.to_string()).unwrap();
    let timer = clock();
    let runtime = Runtime::open(home.home(), timer.clone()).unwrap();
    (home, timer, runtime)
}

fn ask(runtime: &Runtime, now: Timestamp, target: &str, pin: &str) -> Result<Plan, NoRoute> {
    let f = runtime.pin();
    let readings = Subscriptions::new(f.accounts.as_ref().unwrap().clone())
        .read(&f.generation, now)
        .unwrap();
    planning::route_model(&f.generation, &readings, pin, target)
}

#[test]
fn switch_only_channels_do_not_hide_a_bare_key_model() {
    for id in ["claude", "antigravity"] {
        let (_home, _, runtime) = channel(id, false);
        let plan = ask(&runtime, NOW, "shared", "").unwrap();
        assert_eq!(plan.order[0].provider.id, "keys");
        assert!(
            !runtime
                .pin()
                .generation
                .groups
                .listed("named")
                .iter()
                .any(|e| e.provider == id)
        );
    }
}

#[test]
fn direct_disabled_explanations_and_automatic_group_survive_switch_only() {
    for id in ["claude", "antigravity"] {
        let (_home, _, runtime) = channel(id, true);
        let direct = format!("{id}/shared");
        for pin in ["", &format!("{id}@a")] {
            let rejected = ask(&runtime, NOW, &direct, pin).err().unwrap();
            assert_eq!(rejected.status, 404);
            assert_eq!(
                rejected.left.iter().map(|l| l.reason).collect::<Vec<_>>(),
                [Skip::Disabled; 2]
            );
        }
        for target in ["shared", "group/auto-shared"] {
            let plan = ask(&runtime, NOW, target, "").unwrap();
            assert_eq!(plan.scope, "group/auto-shared");
            assert_eq!(plan.order[0].provider.id, "keys");
        }
        assert!(
            !runtime
                .pin()
                .generation
                .groups
                .listed("named")
                .iter()
                .any(|e| e.provider == id)
        );
    }
}

#[test]
fn proxy_account_wakes_into_bare_and_group_routes_at_its_deadline() {
    for auto in [true, false] {
        let (home, time, runtime) = channel("antigravity", auto);
        let before = fs::read(home.path("logins.json")).unwrap();
        assert_eq!(runtime.pin().deadline(), Some(later()));
        assert!(!runtime.poll().unwrap());
        time.advance(jiff::SignedDuration::from_secs(90));
        assert!(runtime.poll().unwrap());
        assert!(!runtime.poll().unwrap());
        assert_eq!(runtime.pin().deadline(), None);
        for target in ["shared", "antigravity/shared"] {
            let plan = ask(&runtime, later(), target, "antigravity@b").unwrap();
            assert_eq!(plan.order[0].row.key, "antigravity@b");
        }
        assert!(fs::read(home.path("logins.json")).unwrap() == before);
    }
}
