use super::*;
use serde::Deserialize;
use serde_json::value::to_raw_value;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Sample {
    case: String,
    asked: String,
    pin: String,
    model: String,
    login: String,
    key: String,
    budget: String,
    cool: String,
    scope: String,
    percent: u8,
    window: u8,
    used: u8,
    reset: i64,
    spent: u8,
    protocol: usize,
    unread: bool,
    credits: bool,
    hidden: bool,
    off: bool,
    barred: bool,
    fallback: bool,
    stop: bool,
    strict: bool,
    groups: Value,
    disabled: Vec<String>,
}

#[derive(Deserialize, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "PascalCase")]
struct Observation {
    order: Vec<String>,
    left: Vec<String>,
    efforts: Vec<String>,
    status: u16,
    retry: u64,
    message: String,
    effort: String,
}

#[derive(Deserialize)]
struct Row {
    #[serde(rename = "Input")]
    input: Sample,
    #[serde(flatten)]
    expected: Observation,
}

impl Sample {
    fn primary(&self) -> ProviderSettings {
        let mut a = if self.key == "planless" {
            let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
            p.id = "a".into();
            p.name = "a".into();
            p.models = vec![self.model.clone()];
            p.add_key("example", None).unwrap();
            p
        } else {
            provider("a", &[&self.model])
        };
        a.enabled = !self.off;
        a.routing
            .insert("routing".into(), to_raw_value("order").unwrap());
        a.discovery
            .insert("unlisted".into(), to_raw_value(&self.hidden).unwrap());
        if self.fallback {
            a.routing
                .insert("fallback".into(), to_raw_value(&["b/y"]).unwrap());
        }
        if self.barred {
            a.keys[0].models = Some(vec!["other".into()]);
        }
        if !self.login.is_empty() {
            a.account_only = true;
            a.keys.clear();
            a.billing
                .insert("capStop".into(), to_raw_value(&self.stop).unwrap());
            if self.strict || self.login == "last" {
                a.models.push("other".into());
            }
        }
        match self.key.as_str() {
            "" => (),
            "pair" => {
                a.keys[0].label = Some("first".into());
                a.add_key("second", Some("second".into())).unwrap();
            }
            "all-off" => a.keys[0].enabled = false,
            "no-url" | "barred-url" => a.keys[0].protocol = Some(Protocol::Messages),
            "barred-url-good" => {
                a.keys[0].protocol = Some(Protocol::Messages);
                a.add_key("second", Some("second".into())).unwrap();
            }
            "off-url" | "off-barred" => {
                if self.key == "off-url" {
                    a.keys[0].protocol = Some(Protocol::Messages);
                }
                a.add_key("second", Some("second".into())).unwrap();
                a.keys[1].enabled = false;
            }
            other => {
                let id = a.add_key("second", Some("second".into())).unwrap();
                match other {
                    "planless" => a.set_key_plan(&id, Some("api")).unwrap(),
                    "protocols" => {
                        a.endpoints.anthropic.clone_from(&a.endpoints.chat);
                        a.keys[0].protocol = Some(Protocol::Chat);
                        a.keys[1].protocol = Some(Protocol::Messages);
                    }
                    _ => {
                        a.keys[1].enabled = false;
                        a.keys[1].off_until = match other {
                            "key-due" => Some(NOW.to_string()),
                            "key-wait" => Some(Timestamp::from_second(3600).unwrap().to_string()),
                            _ => None,
                        };
                        if other == "pin-key" {
                            a.keys.swap(0, 1);
                        }
                    }
                }
            }
        }
        a
    }

    fn fixture(&self) -> Fixture {
        let b = if self.case == "auto" {
            self.model.as_str()
        } else {
            "y"
        };
        let mut defaults = Defaults::default();
        if self.case == "budget-default" {
            defaults.fallback.push("c/w".into());
        }
        let mut providers = vec![self.primary(), provider("b", &[b]), provider("c", &["w"])];
        if self.login == "last" {
            providers.push(provider("d", &["slow"]));
        }
        let live = self.listing(&providers[0]);
        let mut f = Fixture::with_live(
            providers,
            json!({"groups":self.groups}),
            Preferences {
                disabled_models: self.disabled.clone(),
                ..Default::default()
            },
            (if self.login.is_empty() { &[] } else { &["a"] }, defaults),
            &live,
        );
        if self.login == "last" {
            f.readings.busy.insert(f.key("b"));
            f.readings.credits_last.insert("a@owner".into());
            if self.case == "lanes" {
                cool_model(&mut f, "d", "slow");
            } else {
                cool_model(&mut f, "a@owner", &self.model);
            }
        } else if !self.cool.is_empty() {
            f.cool(&self.cool, 3600);
        }
        if !self.budget.is_empty() {
            f.readings.budgets.insert(
                if self.budget == "second" { "b" } else { "a" }.into(),
                Budget {
                    period: "day".into(),
                    limit: 5.,
                    spent: f64::from(self.spent),
                    renew_ms: Some(if self.budget == "second" {
                        60_000
                    } else {
                        self.reset * 1000
                    }),
                    unread: self.budget == "unread",
                    ..Default::default()
                },
            );
        }
        if !self.login.is_empty() {
            self.logins(&mut f);
        }
        f
    }
    fn listing(&self, a: &ProviderSettings) -> std::collections::HashMap<String, catalog::Live> {
        let mut model = catalog::Model {
            id: self.model.clone(),
            name: self.model.clone(),
            ..Default::default()
        };
        let models = match self.case.as_str() {
            "strict-unlisted" => {
                model.keys = vec!["former".into()];
                vec![
                    model,
                    catalog::Model {
                        id: "other".into(),
                        name: "other".into(),
                        keys: vec![a.keys[0].id.clone()],
                        ..Default::default()
                    },
                ]
            }
            "decision-private" => {
                model.kind = catalog::Kind::Decision;
                vec![model]
            }
            _ => return Default::default(),
        };
        [(
            "a".into(),
            catalog::Live {
                models,
                ..Default::default()
            },
        )]
        .into()
    }

    fn logins(&self, f: &mut Fixture) {
        let mut accounts = vec![Account {
            user: "owner".into(),
            ..login("owner")
        }];
        if self.case == "pause-empty" {
            accounts.clear();
        }
        if self.login == "pair" {
            accounts.push(Account {
                user: "peer".into(),
                ..login("peer")
            });
            f.readings.caps.insert(
                "a@peer".into(),
                Cap {
                    percent: 85,
                    unread: if self.unread {
                        "its usage hasn't been read yet".into()
                    } else {
                        String::new()
                    },
                    ..Default::default()
                },
            );
            if !self.unread {
                f.readings.allowances.insert(
                    "a@peer".into(),
                    Allowance {
                        limits: vec![Limit {
                            name: "Week".into(),
                            used: 90.,
                            resets: Some(Timestamp::from_second(self.reset).unwrap()),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                );
            }
        } else if matches!(self.login.as_str(), "off" | "expired") {
            accounts.push(Account {
                user: "user-off".into(),
                disabled: self.login == "off",
                expires_ms: (self.login == "expired").then_some(0),
                ..login("inactive")
            });
        }
        f.readings.accounts.insert("a".into(), accounts);
        if !self.unread || self.login == "pair" {
            f.readings.allowances.insert(
                "a@owner".into(),
                Allowance {
                    limits: vec![Limit {
                        name: "Week".into(),
                        used: f64::from(self.used),
                        credits: self.login == "last",
                        resets: Some(Timestamp::from_second(self.reset).unwrap()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            );
        }
        f.readings.caps.insert(
            "a@owner".into(),
            Cap {
                percent: self.percent,
                no_credits: self.credits,
                windows: [("week".into(), self.window)].into(),
                unread: if self.unread && self.login != "pair" {
                    "its usage hasn't been read yet".into()
                } else {
                    String::new()
                },
            },
        );
    }

    fn observe(&self) -> Observation {
        let mut f = self.fixture();
        let session = Session::identify(&Default::default(), b"{}", &Request::default());
        let table = Affinity::default();
        if self.strict {
            let budgets = std::mem::take(&mut f.readings.budgets);
            let caps = std::mem::take(&mut f.readings.caps);
            let owner = f.run(&format!("a/{}", self.model)).unwrap().order.remove(0);
            f.readings.caps = caps;
            f.readings.budgets = budgets;
            table.remember(
                session.key("", &self.asked),
                &owner,
                Completion {
                    now: 0,
                    turn: 1,
                    usage: &Usage::default(),
                    stood_in: false,
                },
            );
        }
        let mut view = f.view();
        view.facts.tokens = 1;
        if self.case.starts_with("pause-") {
            view.facts.agent = "cursor-local".into();
        }
        if self.strict {
            view.session = Some((&session, &table));
        }
        let mut who;
        if !self.scope.is_empty() {
            who = identity();
            match self.scope.as_str() {
                "team" => {
                    who.models = vec!["group/team".into()];
                    who.accounts = vec!["a/other".into()];
                }
                "ac" => who.models = vec![format!("a/{}", self.model), "c/w".into()],
                "model" => who.models = vec![format!("a/{}", self.model)],
                "other" => who.models = vec!["b/y".into()],
                "restrict-account" => who.accounts = vec!["a/other".into()],
                "allowed-account" => who.accounts = vec!["a/owner".into()],
                _ => unreachable!(),
            }
            view.identity = Some(&who);
        }
        let mut ask = query(&self.asked);
        ask.pin = &self.pin;
        ask.protocol = [
            Protocol::Chat,
            Protocol::Responses,
            Protocol::Messages,
            Protocol::Gemini,
        ][self.protocol];
        let mut got = Observation::default();
        let left = match plan(&f.generation, &mut Scheduler::default(), &view, &ask) {
            Ok(p) => {
                got.status = 200;
                for c in &p.order {
                    let credential = match &c.credential {
                        Credential::Account { user, .. } => user,
                        Credential::Key(k) => k.secret(),
                        Credential::None => "",
                    };
                    got.order.push(format!(
                        "{}/{}:{credential}",
                        c.provider.id, c.row.member.model
                    ));
                    got.efforts
                        .push(p.rule_effort(c, &["low".into(), "high".into()]).into());
                }
                got.effort = p.asked_effort;
                p.left
            }
            Err(e) => {
                got.status = e.status;
                got.message = e.message;
                got.retry = e.retry_after.unwrap_or_default();
                e.left
            }
        };
        got.left = left
            .iter()
            .map(|l| format!("{}/{}:{}", l.provider, l.model, l.detail))
            .collect();
        got
    }
}

fn cool_model(f: &mut Fixture, id: &str, model: &str) {
    let key = if id.contains('@') {
        id.to_owned()
    } else {
        f.key(id)
    };
    let mut rest = classify(
        Target {
            key: &key,
            model,
            ..Default::default()
        },
        Reply {
            status: 404,
            headers: &Default::default(),
            body: b"model not found",
            now: NOW,
        },
        &Options::default(),
        &f.rests,
    )
    .unwrap()
    .rest
    .unwrap();
    rest.until = Timestamp::from_second(3600).unwrap();
    f.rests.record(rest, NOW);
}

impl Row {
    // Old traces omitted inactive and planless keys. Check the exact extra
    // diagnostics as well as the old order. Never mask a change in status.
    fn contract(&mut self) {
        let expected = &mut self.expected;
        let m = &self.input.model;
        match self.input.case.as_str() {
            "budget-many" => {
                assert_eq!(expected.left, [format!("a/{m}:budget")]);
                expected.left.push(format!("a/{m}:budget"));
            }
            "key-off" | "key-wait" | "planless" => {
                assert!(expected.left.is_empty());
                let detail = if self.input.key == "planless" {
                    "not in plan"
                } else {
                    "key disabled"
                };
                expected.left.push(format!("a/{m}:{detail}"));
            }
            "pause-empty" => {
                assert!(expected.left.is_empty());
                expected.left.push("b/y:Paused".into());
            }
            "off-url" | "off-barred" => {
                assert_eq!(expected.left.len(), usize::from(self.input.barred));
                expected.left.push(format!("a/{m}:key disabled"));
            }
            "barred-url-good" => {
                assert!(expected.left.is_empty());
                expected.left.push(format!("a/{m}:barred"));
            }
            "restrict-account" | "pause-denied" => {
                assert_eq!(expected.left, [format!("a/{m}:outside scope")]);
                assert!(
                    expected
                        .message
                        .contains("is not allowed to use the accounts behind")
                );
                expected.left.clear();
                if self.input.case == "pause-denied" {
                    expected.left.push("b/y:Paused".into());
                }
                expected.message =
                    "The gateway key is not allowed to use any account or key behind this model."
                        .into();
            }
            "restrict-model" => {
                assert!(expected.message.contains("may not use"));
                expected.message = "The gateway key may not use this model.".into();
            }
            "restricted-off" => {
                assert!(expected.message.starts_with("magpie knows no model"));
                expected.message = "unknown model, see /v1/models".into();
            }
            _ => (),
        }
    }
}

#[test]
#[ignore = "requires PLAN_OUT.matrix from the 53919f2f82 overlay"]
fn reference_53919_matrix() {
    let path = std::env::var("MOEPIE_PLAN_REFERENCE").unwrap();
    let body = std::fs::read_to_string(format!("{path}.matrix")).unwrap();
    let mut cases = BTreeMap::new();
    let mut errors = BTreeMap::new();
    for line in body.lines() {
        let mut row: Row = serde_json::from_str(line).unwrap();
        row.contract();
        let Row { input, expected } = row;
        let got = input.observe();
        *cases.entry(input.case.clone()).or_insert(0) += 1;
        if input.case == "decision-private" {
            assert_eq!(expected.status, 400);
            assert!(expected.message.contains("only decides"));
            assert_eq!(got.status, 403);
            assert_eq!(got.message, "The gateway key may not use this model.");
        } else if matches!(input.case.as_str(), "budget-first" | "budget-second") {
            assert_eq!(expected.status, 404, "{expected:?}");
            assert!(expected.message.contains("no account"));
            assert_eq!(got.status, 429);
            assert!(got.message.starts_with("X-Magpie-Account: budget reached"));
        } else if input.case == "barred-url" {
            assert_eq!(
                expected,
                Observation {
                    status: 200,
                    order: vec![format!("a/{}:example", input.model)],
                    efforts: vec![String::new()],
                    ..Default::default()
                }
            );
            assert_eq!(got.status, 403);
            assert_eq!(got.left, [format!("a/{}:barred", input.model)]);
            assert!(
                got.message
                    .contains("each one's own list of models leaves it out")
            );
            assert!(got.order.is_empty());
        } else if input.case == "scope-fallback" {
            assert_eq!(
                (expected.status, expected.retry),
                (429, (input.reset + 1) as u64)
            );
            assert!(expected.message.starts_with("usage cap reached:"));
            assert_eq!(expected.left, [format!("a/{}:usage cap", input.model)]);
            assert_eq!(
                got,
                Observation {
                    status: 200,
                    order: vec!["c/w:example".into()],
                    efforts: vec![String::new()],
                    left: expected.left,
                    ..Default::default()
                }
            );
        } else if got != expected {
            let n = errors.entry(input.case.clone()).or_insert(0);
            *n += 1;
            if *n == 1 {
                eprintln!(
                    "{} {}\nGo {expected:?}\nRust {got:?}",
                    input.case, input.asked
                );
            }
        }
    }
    eprintln!("coverage {cases:?}");
    assert!(errors.is_empty(), "mismatches {errors:?}");
    assert_eq!(cases.len(), 88);
    assert!(cases.values().all(|n| *n == 8));
}
