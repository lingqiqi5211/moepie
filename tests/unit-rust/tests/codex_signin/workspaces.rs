use super::*;
use moepie_core::{
    accounts::{
        Source,
        codex::{self, Auth},
    },
    logins::proxy::{Choice, Route},
};
#[path = "workspaces/legacy.rs"]
mod legacy;
const TEAM: &str = "x.eyJlbWFpbCI6ImFAZXhhbXBsZS5pbnZhbGlkIiwiaHR0cHM6Ly9hcGkub3BlbmFpLmNvbS9hdXRoIjp7ImNoYXRncHRfcGxhbl90eXBlIjoidGVhbSJ9fQ.x";
const PLUS: &str = "x.eyJlbWFpbCI6ImFAZXhhbXBsZS5pbnZhbGlkIiwiaHR0cHM6Ly9hcGkub3BlbmFpLmNvbS9hdXRoIjp7ImNoYXRncHRfcGxhbl90eXBlIjoicGx1cyJ9fQ.x";
const BASE: &str = "a@example.invalid · Team";
const NOW: Timestamp = Timestamp::UNIX_EPOCH;
pub(super) fn team(ws: &str, token: &str) -> Value {
    let mut value = auth(ws, token);
    value["tokens"]["id_token"] = json!(TEAM);
    value
}
fn login(h: &TestSandbox, raw: Value, choice: Option<Choice>) -> AccountKey {
    let db = library(h);
    let rev = providers(h).snapshot().get("codex").unwrap().revision();
    let ticket = Ticket::begin(db, key(""), rev, choice).unwrap();
    let auth = Auth::parse(raw.to_string().as_bytes()).unwrap();
    local(h)
        .begin(h.home(), NOW)
        .unwrap()
        .commit(ticket, auth.connection(NOW).unwrap(), NOW, || true)
        .unwrap()
        .key
}
#[test]
fn same_email_team_seats_keep_proxies_preferences_and_siblings_after_relogin() {
    let h = home();
    providers(&h).insert(codex::provider()).unwrap();
    let hidden = team("shared08-first", "hidden");
    let rows = json!([{"id":"hidden","user":format!("{BASE} · shared08"),"agent":"codex","auth":hidden,"hidden":"gone"},{"id":"legacy","user":"legacy","agent":"codex","auth":{"tokens":{"account_id":"shared08-next"}}}]);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    let first = login(&h, team("ws-one", "one"), Some(Choice::Direct));
    let second = login(&h, team("shared08-next", "two"), Some(Choice::Global));
    let third = login(&h, team("shared08-third", "three"), Some(Choice::Direct));
    assert_ne!(first, second);
    assert_ne!(second, third);
    let db = library(&h);
    let handle = db.saved("codex").unwrap();
    let a = handle.get(&first).unwrap();
    let b = handle.get(&second).unwrap();
    let c = handle.get(&third).unwrap();
    assert_eq!(a.login.user, BASE);
    assert!(!a.login.on);
    assert!(b.login.on);
    assert_eq!(b.login.user, format!("{BASE} · shared08 (2)"));
    assert_eq!(c.login.user, format!("{BASE} · shared08 (3)"));
    let original = fs::read(h.path(".codex/auth.json")).unwrap();
    let mut changed = team("shared08-next", "new");
    changed["tokens"]["id_token"] = json!(PLUS);
    assert_eq!(login(&h, changed, None), second);
    let updated = handle.get(&second).unwrap();
    assert_eq!(updated.login.plan, "plus");
    assert_eq!(updated.login.user, b.login.user);
    assert_eq!(updated.login.on, b.login.on);
    let set = providers(&h).snapshot();
    let p = set.get("codex").unwrap();
    for (row, proxy) in [(&a, Some("direct")), (&b, None), (&c, Some("direct"))] {
        assert_eq!(
            Route::choose(p, Some(&row.login.user), None)
                .unwrap()
                .choice(),
            proxy
        );
    }
    let sources: Value = serde_json::from_str(p.accounts["accountProxySources"].get()).unwrap();
    assert_eq!(sources[b.login.user.to_lowercase()], "global");
    for row in [&a, &c] {
        assert_eq!(
            handle.get(&row.login.key).unwrap().record.get(),
            row.record.get()
        );
    }
    assert_eq!(fs::read(h.path(".codex/auth.json")).unwrap(), original);
    assert_eq!(
        login(&h, team("shared08-first", "again"), None),
        key("hidden")
    );
    assert!(!handle.get(&key("hidden")).unwrap().hidden);
    local(&h).forget(&db, &second, NOW).unwrap();
    assert_eq!(handle.get(&first).unwrap().record.get(), a.record.get());
    assert_eq!(handle.get(&third).unwrap().record.get(), c.record.get());
}
#[test]
fn other_home_removal_tracks_only_its_generation_and_relogin_writes_that_home() {
    let h = home();
    let main = h.path("container/profile");
    let selected = Codex::isolated(h.home(), main.clone(), None);
    put(&h, "container/profile", auth("ws-one", "main"));
    put(&h, ".codex", auth("ws-two", "two"));
    let rows = || {
        selected
            .discover(h.home(), NOW)
            .unwrap()
            .logins(&[], NOW)
            .unwrap()
    };
    let db = library(&h);
    let logins = rows();
    assert_eq!(logins.len(), 2);
    let other = &logins.iter().find(|row| !row.active).unwrap().key;
    selected.forget(&db, other, NOW).unwrap();
    assert_eq!(rows().len(), 1);
    assert_eq!(read(&h, ".codex/auth.json"), auth("ws-two", "two"));
    put(&h, ".codex", auth("ws-two", "new"));
    assert_eq!(rows().len(), 2);
    let ticket = Ticket::add_codex(db).unwrap();
    let next = auth("ws-two", "latest");
    let c = Auth::parse(next.to_string().as_bytes())
        .unwrap()
        .connection(NOW)
        .unwrap();
    selected
        .begin(h.home(), NOW)
        .unwrap()
        .commit(ticket, c, NOW, || true)
        .unwrap();
    assert_eq!(read(&h, ".codex/auth.json"), next);
    assert_eq!(
        read(&h, "container/profile/auth.json"),
        auth("ws-one", "main")
    );
}
#[test]
fn removed_home_stays_untouched_during_relogin_checkout_renewal_and_switch() {
    let h = home();
    let local = local(&h);
    let db = library(&h);
    providers(&h).insert(codex::provider()).unwrap();
    put(&h, ".codex", team("ws-one", "main"));
    put(&h, ".codex-other", team("ws-two", "removed"));
    let main = h.path(".codex/auth.json");
    let fallback = h.path(".codex-other/auth.json");
    let primary = fs::read(&main).unwrap();
    let removed = fs::read(&fallback).unwrap();
    let rows = local
        .discover(h.home(), NOW)
        .unwrap()
        .logins(&[], NOW)
        .unwrap();
    let other = rows.iter().find(|row| !row.active).unwrap();
    local.forget(&db, &other.key, NOW).unwrap();
    let markers = h.path("codex-homes-removed.json");
    let marker_bytes = fs::read(&markers).unwrap();

    let next = login(&h, team("ws-two", "fresh"), None);
    assert_eq!(fs::read(&fallback).unwrap(), removed);
    assert_eq!(fs::read(&main).unwrap(), primary);
    assert_eq!(fs::read(&markers).unwrap(), marker_bytes);
    let row = db.saved("codex").unwrap().get(&next).unwrap();
    let stored: Value = serde_json::from_str(row.record.get()).unwrap();
    assert_eq!(stored["home"], "");
    assert_eq!(stored["auth"], team("ws-two", "fresh"));
    assert_eq!(
        local.checkout(&db, &next, NOW).unwrap().auth.access().0,
        b"fresh"
    );

    let checked = local.rotation(&db, &next, NOW).unwrap();
    let rotated = checked
        .auth
        .rotated(
            &json!({"access_token":"rotated","refresh_token":"rotated-refresh"}),
            NOW,
        )
        .unwrap();
    checked.persist(&local, &db, &rotated, NOW).unwrap();
    assert_eq!(fs::read(&fallback).unwrap(), removed);
    assert_eq!(fs::read(&main).unwrap(), primary);
    local.switch(&db, &next, NOW).unwrap();
    assert_eq!(
        read(&h, ".codex/auth.json")["tokens"]["refresh_token"],
        "rotated-refresh"
    );
    assert_eq!(fs::read(&fallback).unwrap(), removed);
    assert_eq!(fs::read(markers).unwrap(), marker_bytes);
}

#[test]
fn a_removed_secondary_becomes_live_when_explicitly_selected_as_primary() {
    let h = home();
    let normal = local(&h);
    let db = library(&h);
    put(&h, ".codex", team("ws-one", "main"));
    put(&h, ".codex-other", team("ws-two", "selected"));
    let primary = fs::read(h.path(".codex/auth.json")).unwrap();
    let rows = normal
        .discover(h.home(), NOW)
        .unwrap()
        .logins(&[], NOW)
        .unwrap();
    let other = rows.iter().find(|row| !row.active).unwrap();
    normal.forget(&db, &other.key, NOW).unwrap();
    let selected = Codex::isolated(h.home(), h.path(".codex-other"), None);
    let rows = selected
        .discover(h.home(), NOW)
        .unwrap()
        .logins(&[], NOW)
        .unwrap();
    assert!(rows.iter().any(|row| row.active && row.key == other.key));
    let checked = selected.checkout(&db, &other.key, NOW).unwrap();
    assert_eq!(checked.auth.access().0, b"selected");
    selected.forget(&db, &other.key, NOW).unwrap();
    assert!(!h.path(".codex-other/auth.json").exists());
    assert_eq!(fs::read(h.path(".codex/auth.json")).unwrap(), primary);
}

#[test]
fn discovered_seats_keep_ids_and_names_when_a_bookmark_is_added() {
    for first in ["ws-one", "ws-two"] {
        let h = home();
        providers(&h).insert(codex::provider()).unwrap();
        put(&h, ".codex", team("ws-one", "primary"));
        put(&h, ".codex-other", team("ws-two", "secondary"));
        let db = library(&h);
        let local = local(&h);
        let initial = local
            .discover(h.home(), NOW)
            .unwrap()
            .logins(&[], NOW)
            .unwrap();
        let main = initial.iter().find(|r| r.active).unwrap();
        let other = initial.iter().find(|r| !r.active).unwrap();
        assert_eq!(main.user, BASE);
        assert_eq!(other.user, format!("{BASE} · ws-two"));
        let third = login(&h, team("ws-three", "third"), Some(Choice::Global));
        let saved = db.saved("codex").unwrap();
        assert_eq!(
            saved.get(&third).unwrap().login.user,
            format!("{BASE} · ws-three")
        );
        for (ws, row) in [("ws-one", main), ("ws-two", other)] {
            let check = local.checkout(&db, &row.key, NOW).unwrap();
            assert_eq!(check.user, row.user);
            assert_eq!(check.auth.account_id, ws);
        }
        let (second, a, b) = if first == "ws-one" {
            ("ws-two", main, other)
        } else {
            ("ws-one", other, main)
        };
        for (ws, row) in [(first, a), (second, b)] {
            let key = login(&h, team(ws, "again"), None);
            assert_eq!(key, row.key);
            assert_eq!(saved.get(&key).unwrap().login.user, row.user);
        }
        assert_eq!(read(&h, ".codex/auth.json"), team("ws-one", "again"));
        assert_eq!(read(&h, ".codex-other/auth.json"), team("ws-two", "again"));
    }
}
#[test]
fn access_only_expiry_is_inclusive_and_never_spends_an_embedded_refresh_token() {
    let h = home();
    let db = library(&h);
    let local = local(&h);
    let raw = auth("ws-one", "x.eyJleHAiOjEwMH0.x").to_string();
    let at = Timestamp::from_second(100).unwrap();
    let before = Timestamp::from_second(99).unwrap();
    assert_eq!(
        local.import_access_only(&db, raw.as_bytes(), at),
        Err(Error::Expired)
    );
    let id = local
        .import_access_only(&db, raw.as_bytes(), before)
        .unwrap();
    assert!(local.checkout(&db, &id, before).is_ok());
    let path = h.path("logins.json");
    let stored = fs::read(&path).unwrap();
    assert_eq!(
        local.import_access_only(&db, raw.as_bytes(), at),
        Err(Error::Expired)
    );
    assert_eq!(fs::read(&path).unwrap(), stored);
    assert!(matches!(local.checkout(&db, &id, at), Err(Error::Expired)));
    assert!(matches!(
        local.rotation(&db, &id, before),
        Err(Error::Refused)
    ));
    assert!(local.switch(&db, &id, before).is_err());
    assert!(!h.path(".codex/auth.json").exists());
}
