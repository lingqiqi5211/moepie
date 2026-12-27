use super::*;
use moepie_core::{
    fs_store::FileLock,
    logins::{Secret, Warning},
};
use moepie_server::{
    management::login::{LoginInput, LoginMethod, LoginProxy, LoginState},
    signin::{
        Activation, Adapter, Challenge, Grant, Method, Network, Operation, Poll, Registry, Scope,
    },
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
struct TestAdapter;
struct Prepared {
    root: PathBuf,
    before: Vec<u8>,
}
impl Activation for Prepared {
    fn activate(self: Box<Self>, key: &AccountKey) -> Result<(), Error> {
        let _providers =
            FileLock::take(&self.root.join("v2/providers.json.lock"), Duration::ZERO).unwrap();
        let _accounts =
            FileLock::take(&self.root.join("logins.json.lock"), Duration::ZERO).unwrap();
        let saved: Value =
            serde_json::from_slice(&fs::read(self.root.join("logins.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["id"], key.id);
        assert_eq!(saved[0]["auth"]["token"], "new");
        let path = self.root.join("active");
        if fs::read(&path).unwrap() != self.before {
            return Err(Error::Conflict);
        }
        fs::write(path, "activated").unwrap();
        Ok(())
    }
}
impl Adapter for TestAdapter {
    fn prepare_activation(
        &self,
        root: &Path,
        _: &AccountKey,
    ) -> Result<Option<Box<dyn Activation>>, Error> {
        Ok(Some(Box::new(Prepared {
            root: root.into(),
            before: fs::read(root.join("active")).unwrap(),
        })))
    }
    fn begin<'a>(&'a self, _: &'a Network, _: Method, state: &'a str) -> Operation<'a, Challenge> {
        Box::pin(async move {
            Ok(Challenge::Browser {
                url: format!("https://login.invalid/?state={state}"),
                redirect: "https://return.invalid/finish".into(),
                link_only: true,
                paste_only: true,
                verifier: Secret(vec![1]),
            })
        })
    }
    fn exchange<'a>(
        &'a self,
        _: &'a Network,
        _: Grant<'a>,
        _: Option<&'a Secret>,
    ) -> Operation<'a, Poll> {
        Box::pin(async { Ok(Poll::Approved(Secret(vec![2]))) })
    }
    fn identify<'a>(&'a self, _: &'a Network, _: Secret) -> Operation<'a, Connection> {
        Box::pin(async {
            Ok(Connection {
                seat: "seat".into(),
                user: "User".into(),
                fields: [(
                    "auth".into(),
                    to_raw_value(&json!({"token":"new"})).unwrap(),
                )]
                .into(),
            })
        })
    }
    fn seat(&self, _: &SavedLogin) -> Result<String, Error> {
        Ok("seat".into())
    }
}
fn before_approval(h: &TestSandbox, case: &str) -> bool {
    if case == "account failure" {
        fs::create_dir(h.path("logins.json.bak")).unwrap();
    }
    if case == "both" {
        let backup = h.path("v2/providers.json.bak");
        if backup.exists() {
            fs::remove_file(&backup).unwrap()
        }
        fs::create_dir(backup).unwrap();
    }
    let external = matches!(case, "external change" | "both");
    if external {
        fs::write(h.path("active"), "other").unwrap();
    }
    external
}
#[tokio::test]
async fn activation_only_after_durable_save_and_release_preserves_both_warnings() {
    for case in [
        "cancel",
        "account failure",
        "external change",
        "both",
        "success",
    ] {
        let h = home();
        let mut p = ProviderSettings::new("pool");
        p.account_only = true;
        let rev = providers(&h)
            .insert(p)
            .unwrap()
            .get("pool")
            .unwrap()
            .revision();
        let before = r#"[{"id":"one","agent":"pool","user":"User","auth":{"token":"old"}}]"#;
        fs::write(h.path("logins.json"), before).unwrap();
        fs::write(h.path("active"), "original").unwrap();
        let rt = Arc::new(Runtime::open(h.home(), Arc::new(SystemClock)).unwrap());
        let mut registry = Registry::default();
        registry.register("pool", Arc::new(TestAdapter), None);
        let host = registry.sign_ins(rt);
        let scope = Scope {
            session: "session".into(),
            target: AccountKey {
                provider: "pool".into(),
                id: "one".into(),
            },
        };
        let start = host
            .start(
                scope.clone(),
                rev,
                LoginInput {
                    method: LoginMethod::Browser,
                    proxy: Some(LoginProxy::Global {}),
                },
            )
            .await
            .unwrap();
        let id = &start.login_id;
        let external = before_approval(&h, case);
        if case == "cancel" {
            host.cancel(&scope, id).unwrap();
        } else {
            let state = start
                .sign_in_url
                .as_deref()
                .unwrap()
                .split_once("state=")
                .unwrap()
                .1;
            host.submit(
                &scope,
                id,
                &format!("https://return.invalid/finish?state={state}&code=x"),
            )
            .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(10), host.wait_done(&scope, id))
            .await
            .unwrap()
            .unwrap();
        let state = host.status(&scope, id).unwrap().state;
        if matches!(case, "cancel" | "account failure") {
            assert!(matches!(
                (case, state),
                ("cancel", LoginState::Canceled) | ("account failure", LoginState::Failed)
            ));
            assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), before);
        } else {
            assert!(matches!(state, LoginState::Connected));
            assert_eq!(read(&h, "logins.json")[0]["auth"]["token"], "new");
        }
        assert_eq!(
            host.warning(&scope, id).unwrap(),
            match case {
                "both" => Some(Warning::ProxyNotSavedAndNotActivated),
                "external change" => Some(Warning::NotActivated),
                _ => None,
            }
        );
        assert_eq!(
            fs::read_to_string(h.path("active")).unwrap(),
            if external {
                "other"
            } else if case == "success" {
                "activated"
            } else {
                "original"
            }
        );
        host.shutdown().await;
    }
}
