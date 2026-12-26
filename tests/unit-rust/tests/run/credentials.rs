use super::*;
use moepie_core::{
    access::{
        AccountRef, Accounts, Credential, Edit, FILE_NAME, Identity, Issue, KeyStore, NewKey,
    },
    budget::Limit,
};

pub(super) fn tokens(tokens: i64) -> Edit {
    Edit::Limit(
        None,
        Limit {
            tokens,
            ..Default::default()
        },
    )
}

pub(super) fn only(provider: &str, id: &str) -> Accounts {
    Accounts::resolve(
        &[format!("{provider}/{id}")],
        &[AccountRef {
            provider,
            id,
            label: id,
        }],
    )
    .unwrap()
}

impl Rig {
    pub(super) async fn classifier_without_fallback(&mut self) {
        // Disjoint issuer and child account lists exclude all of b. Only a/m
        // and the classifier a/n can draw on this one-call budget.
        let models = vec!["group/class".into()];
        let (keys, parent) = self.credential([Edit::Models(models.clone()), Edit::Issues(true)]);
        let now = self.gateway.services().clock.now();
        let by = keys.check(parent.secret(), now).unwrap();
        let child = keys
            .issue(
                Some(&by),
                Issue {
                    ttl: Duration::from_secs(3600),
                    models,
                    accounts: only("b", "child"),
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        keyed::edit(&keys, &child, tokens(1), now);
        keyed::edit(&keys, &parent, Edit::Accounts(only("b", "parent")), now);
        let who = self.use_key(keys, &child).await;
        assert_eq!(who.blocked_providers, ["b"]);
    }
    pub(super) fn credential(
        &self,
        edits: impl IntoIterator<Item = Edit>,
    ) -> (KeyStore, Credential) {
        let keys = KeyStore::create(&self.home.path(FILE_NAME)).unwrap();
        let key = keys.add("limited", NewKey::Generated).unwrap();
        let now = self.gateway.services().clock.now();
        for change in edits {
            keyed::edit(&keys, &key, change, now);
        }
        (keys, key)
    }

    pub(super) async fn keyed_url(&mut self, keys: KeyStore, key: &Credential) -> String {
        let (url, task) = listen(keyed::with_key(&self.gateway, keys, key)).await;
        self.tasks.push(task);
        url
    }

    pub(super) async fn use_key(&mut self, keys: KeyStore, key: &Credential) -> Identity {
        let who = keys
            .check(key.secret(), self.gateway.services().clock.now())
            .unwrap();
        self.url = self.keyed_url(keys, key).await;
        who
    }

    pub(super) async fn restricted(&mut self, edits: impl IntoIterator<Item = Edit>) -> Identity {
        let (keys, key) = self.credential(edits);
        self.use_key(keys, &key).await
    }
}
