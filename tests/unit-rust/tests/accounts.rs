use moepie_core::{
    access::{AccountRef, Accounts},
    accounts::{AccountKey, Error, Login, SavedLogin, Source},
    clock::Timestamp,
};

/// A host can keep its own credentials and publish only account facts.
struct Example;

impl Source for Example {
    fn provider(&self) -> &str {
        "example"
    }

    fn agent(&self) -> &str {
        "plugin:example"
    }

    fn logins(&self, _: &[SavedLogin], now: Timestamp) -> Result<Vec<Login>, Error> {
        Ok(vec![Login {
            key: AccountKey {
                provider: self.provider().into(),
                id: "seat-7".into(),
            },
            agent: self.agent().into(),
            user: "North".into(),
            plan: "Team".into(),
            seen: Some(now),
            active: false,
            on: false,
            paused: false,
            off_until: None,
            own: false,
            switchable: false,
            returns: true,
            lapsed: Some(moepie_core::accounts::Lapse::new("Sign in again")?),
            expires: None,
            listed: None,
        }])
    }
}

#[test]
fn disabled_login_keeps_its_public_pin_across_a_rename() {
    let source: &dyn Source = &Example;
    let mut rows = source.logins(&[], Timestamp::UNIX_EPOCH).unwrap();
    let login = &mut rows[0];
    assert!(!login.on && !login.own && !login.switchable && login.returns);
    assert_eq!(login.lapsed.unwrap().reason(), "Sign in again");
    assert!(moepie_core::accounts::Lapse::new("bad\nline").is_err());
    let pin = login.key.pin();
    assert_eq!(pin, "example/seat-7");
    login.user = "South".into();
    login.plan = "Personal".into();
    assert_eq!(login.key.pin(), pin);

    let known = [AccountRef {
        provider: &login.key.provider,
        id: &login.key.id,
        label: &login.user,
    }];
    assert!(Accounts::resolve(&[pin], &known).is_ok());
    assert!(Accounts::resolve(&["other/seat-7".into()], &known).is_err());
    assert!(Accounts::resolve(&["example/North".into()], &known).is_err());
}
