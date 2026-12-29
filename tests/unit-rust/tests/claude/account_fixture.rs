use moepie_core::{
    accounts::{
        Library,
        claude::{Claude, Location, Security, View},
    },
    clock::SystemClock,
};
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};

pub(super) fn auth(label: &str, expiry: u64) -> Value {
    json!({"claudeAiOauth":{"accessToken":format!("test-{label}"),"refreshToken":format!("synthetic-{label}"),"expiresAt":expiry,"subscriptionType":"pro"}})
}
pub fn row(id: &str) -> Value {
    let team = id != "a";
    let user = if team {
        format!("me@example.invalid · {id}")
    } else {
        "me@example.invalid".into()
    };
    let mut auth = auth(id, 100);
    let plan = if team { "team" } else { "pro" };
    auth["claudeAiOauth"]["subscriptionType"] = plan.into();
    json!({"id":id,"user":user,"agent":"claude","on":true,"plan":plan,"auth":auth,"profile":{"accountUuid":"same","organizationUuid":id,"emailAddress":"me@example.invalid","organizationName":id}})
}
pub fn put(path: impl AsRef<Path>, data: &Value) {
    fs::write(path, serde_json::to_vec(data).unwrap()).unwrap();
}
pub fn host(root: &Path, security: Option<Security>) -> Claude {
    let library = Arc::new(
        Library::new(root, Arc::new(SystemClock), vec![Arc::new(View::default())]).unwrap(),
    );
    Claude::new(
        library,
        Location::home(root, Some(&root.join("home")), security).unwrap(),
        Arc::new(SystemClock),
    )
    .unwrap()
}
pub fn setup() -> (tempfile::TempDir, Claude) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("home")).unwrap();
    put(
        root.join("logins.json"),
        &json!([row("a"), row("b"), row("c")]),
    );
    let claude = host(root, None);
    (temp, claude)
}
