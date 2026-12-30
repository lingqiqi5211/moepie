#[path = "plan/combined.rs"]
mod combined;
#[path = "plan/matrix.rs"]
mod matrix;
#[path = "plan/paths.rs"]
mod paths;
#[path = "plan/reference.rs"]
mod reference;
#[path = "plan/regression.rs"]
mod regression;
#[path = "plan/review.rs"]
mod review;

use jiff::{Timestamp, tz::TimeZone};
use moepie_core::{
    access::{Identity, KeyStore, NewKey},
    allowance::{Allowance, Limit},
    catalog::{self, Metadata, Preferences},
    outage::{Options, Reply, RestTable, Target, classify},
    pricing::{Price, PriceLookup},
    providers::{ProviderSet, ProviderSettings},
    routes::{
        Mode, Planning, Scheduler, Skip,
        groups::{Defaults, Inputs, Snapshot},
    },
};
use moepie_gateway::{
    affinity::{Affinity, Completion},
    live::Generation,
    plan::*,
    session::Session,
};
use moepie_protocol::{
    Protocol,
    ir::{Request, Usage},
    request::parse,
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::sync::Arc;

static ZONE: TimeZone = TimeZone::UTC;
const NOW: Timestamp = Timestamp::UNIX_EPOCH;
struct Prices;
impl PriceLookup for Prices {
    fn price(&self, _: &str, _: &str, _: Timestamp) -> Option<Price> {
        None
    }
}
fn provider(name: &str, models: &[&str]) -> ProviderSettings {
    let mut p = ProviderSettings::new(name);
    p.endpoints.chat = Some("https://relay.invalid/v1".into());
    p.add_key("example", None).unwrap();
    p.models = models.iter().map(|m| m.to_string()).collect();
    p
}
struct Fixture {
    generation: Generation,
    directory: Directory,
    readings: Readings,
    rests: RestTable,
    defaults: Defaults,
}
impl Fixture {
    fn build(providers: Vec<ProviderSettings>, config: Value, prefs: Preferences) -> Self {
        Self::with_accounts(providers, config, prefs, &[])
    }
    fn with_accounts(
        providers: Vec<ProviderSettings>,
        config: Value,
        prefs: Preferences,
        ids: &[&str],
    ) -> Self {
        Self::configured(providers, config, prefs, ids, Defaults::default())
    }
    fn configured(
        providers: Vec<ProviderSettings>,
        config: Value,
        prefs: Preferences,
        ids: &[&str],
        defaults: Defaults,
    ) -> Self {
        Self::with_live(
            providers,
            config,
            prefs,
            (ids, defaults),
            &Default::default(),
        )
    }
    fn with_live(
        providers: Vec<ProviderSettings>,
        config: Value,
        prefs: Preferences,
        (ids, defaults): (&[&str], Defaults),
        live: &std::collections::HashMap<String, catalog::Live>,
    ) -> Self {
        let providers = Arc::new(ProviderSet {
            version: 1,
            providers,
        });
        let (catalog, metadata) =
            catalog::Snapshot::build_shared(&providers, &prefs, Metadata::default(), live, NOW)
                .unwrap();
        let catalog = Arc::new(catalog);
        let input = Inputs {
            catalog: catalog.clone(),
            providers: providers.clone(),
            preferences: prefs.into(),
            metadata,
            now: NOW,
            defaults: defaults.clone(),
        };
        let config = serde_json::from_value(config).unwrap();
        let groups = Arc::new(if ids.is_empty() {
            Snapshot::build(input, config)
        } else {
            Snapshot::build_with_accounts(
                input,
                config,
                &ids.iter().map(|id| id.to_string()).collect(),
            )
        });
        let generation = Generation {
            settings: Arc::default(),
            serial: 1,
            local_inputs: providers.clone(),
            providers,
            catalog,
            groups,
            prices: Arc::new(Prices),
        };
        Self {
            directory: Directory::new(&generation),
            generation,
            readings: Readings::default(),
            rests: RestTable::default(),
            defaults,
        }
    }
    fn sample(groups: Value) -> Self {
        Self::build(
            vec![
                provider("a", &["x", "y", "tag:low", "claude-opus-4.6"]),
                provider("b", &["x", "z"]),
            ],
            json!({"groups":groups}),
            Preferences::default(),
        )
    }
    fn key(&self, p: &str) -> String {
        format!(
            "{p}#{}",
            self.generation.providers.get(p).unwrap().keys[0].id
        )
    }
    fn cool(&mut self, p: &str, seconds: i64) {
        let mut rest = classify(
            Target {
                key: &self.key(p),
                model: "x",
                ..Default::default()
            },
            Reply {
                status: 429,
                headers: &Default::default(),
                body: b"rate limit",
                now: NOW,
            },
            &Options::default(),
            &self.rests,
        )
        .unwrap()
        .rest
        .unwrap();
        rest.until = Timestamp::from_second(seconds).unwrap();
        self.rests.record(rest, NOW);
    }
    fn view(&self) -> View<'_> {
        View {
            planning: Planning {
                now: NOW,
                rests: &self.rests,
                defaults: &self.defaults,
                prices: None,
                mode: Mode::Peek,
            },
            directory: &self.directory,
            zone: &ZONE,
            readings: &self.readings,
            identity: None,
            session: None,
            facts: Default::default(),
            turns: Default::default(),
        }
    }
    fn run(&self, model: &str) -> Result<Plan, NoRoute> {
        plan(
            &self.generation,
            &mut Scheduler::default(),
            &self.view(),
            &query(model),
        )
    }
    fn refusal(&self, model: &str) -> NoRoute {
        self.run(model).err().expect("expected refusal")
    }
}
fn plan(
    g: &Generation,
    scheduler: &mut Scheduler,
    view: &View<'_>,
    query: &Query<'_>,
) -> Result<Plan, NoRoute> {
    moepie_gateway::plan::plan(g, scheduler, view, query).map_err(|error| match error {
        PlanError::Refused(e) => e,
        PlanError::Need(need) => panic!("missing classification for {:?}", need.path),
    })
}
fn query(model: &str) -> Query<'_> {
    Query {
        model,
        protocol: Protocol::Chat,
        pin: "",
        request: None,
    }
}
fn ids(p: &Plan) -> Vec<&str> {
    p.order.iter().map(|c| c.provider.id.as_str()).collect()
}
fn login(id: &str) -> Account {
    Account {
        id: id.into(),
        user: format!("label-{id}"),
        agent: "codex".into(),
        ..Default::default()
    }
}
fn identity() -> Identity {
    let home = TestSandbox::new();
    let keys = KeyStore::create(&home.path(moepie_core::access::FILE_NAME)).unwrap();
    let k = keys.add("caller", NewKey::Generated).unwrap();
    keys.check(k.secret(), NOW).unwrap()
}
#[test]
fn names_and_gemini_auto() {
    let f = Fixture::sample(
        json!([{"id":"team","former":["old"],"name":"Team group","members":["b/z","a/y"],"routing":"order"}]),
    );
    for model in [
        "team",
        "Team group",
        "group/old",
        "group/team",
        "group~team",
    ] {
        let p = f.run(model).unwrap();
        assert_eq!(p.scope, "group/team");
        assert_eq!(ids(&p), ["b", "a"]);
    }
    for model in ["a/y", "a~y", "y", "anthropic/y"] {
        assert_eq!(f.run(model).unwrap().scope, "a/y");
    }
    assert_eq!(
        f.run("a/claude-opus-4-6").unwrap().scope,
        "a/claude-opus-4.6"
    );
    assert_eq!(f.run("a/tag:low").unwrap().scope, "a/tag:low");
    assert_eq!(f.run("a/y:off[1m]").unwrap().asked_effort, "none");
    assert_eq!(f.run("a/y:high").unwrap().asked_effort, "high");
    assert_eq!(f.run("a/unlisted").unwrap().scope, "a/unlisted");
    let mut q = query("auto/x");
    q.protocol = Protocol::Gemini;
    let auto = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q).unwrap();
    assert_eq!(ids(&auto), ["a", "b"]);
    assert_eq!(auto.scope, f.run("x").unwrap().scope);
    assert_eq!(f.refusal("a/").status, 400);
}
#[test]
fn nested_folder_rules_and_cycles() {
    let f = Fixture::sample(json!([
        {"id":"root","routing":"order","members":["a/y","group/inner"],"rules":[{"folders":["/work"],"use":"group/inner"}]},
        {"id":"inner","routing":"order","members":["group/root","a/x","b/z"],"rules":[{"folders":["/work/app"],"use":"b/z","useEffort":"high"}],"patience":-1,"firstToken":13}
    ]));
    let req = parse(
        Protocol::Chat,
        br#"{"model":"root","messages":[{"role":"user","content":"<cwd>/work/app</cwd>"}]}"#,
    )
    .unwrap();
    let mut q = query("root");
    q.request = Some(&req);
    let p = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q).unwrap();
    assert_eq!(p.order.len(), 3);
    let first = &p.order[0];
    assert_eq!(first.provider.id, "b");
    assert_eq!(
        (first.place, first.policy.patience, first.policy.first_token),
        (2, 0, 13)
    );
    assert_eq!(p.rules.len(), 2);
    assert_eq!(p.rule_effort(first, &["low".into(), "high".into()]), "high");
    assert_eq!(p.rule_effort(&p.order[2], &["high".into()]), "");
    assert_eq!(f.run("root").unwrap().order[0].row.member.model, "y");
}
#[test]
fn directory_sources_and_last_agent_text() {
    for (text, path) in [
        (
            " - Primary working directory: /a&b &lt;c&gt; 中文",
            "/a&b <c> 中文",
        ),
        ("<cwd>/a&amp;b &#x3c;c&#62;</cwd>", "/a&b <c>"),
        ("<cwd>\n/My Proj\n</cwd>", "/My Proj"),
        ("<env>\n Working directory: /oss\n</env>", "/oss"),
        ("Working directory: /outside", ""),
        (
            "<cwd>/old</cwd>\nPrimary working directory: /next (was /old)",
            "/next",
        ),
    ] {
        let body=json!({"model":"x","messages":[{"role":"system","content":text},{"role":"user","content":"hello"},{"role":"assistant","content":"<cwd>/ignore</cwd>"}]}).to_string();
        assert_eq!(
            work_dir(&parse(Protocol::Chat, body.as_bytes()).unwrap()),
            path
        );
    }
}
#[test]
fn signed_in_providers_join_saved_and_auto_groups() {
    let build = |enabled, ids: &[&str]| {
        let mut p = ProviderSettings::new("codex");
        p.account_only = true;
        p.enabled = enabled;
        p.models = vec!["x".into()];
        let mut f = Fixture::with_accounts(
            vec![p, provider("a", &["x"])],
            json!({"groups":[{"id":"team","members":["codex/x","a/x"]}]}),
            Preferences::default(),
            ids,
        );
        f.readings.accounts.insert(
            "codex".into(),
            vec![
                Account {
                    disabled: true,
                    ..login("disabled")
                },
                Account {
                    expires_ms: Some(0),
                    ..login("expired")
                },
                login("ok"),
            ],
        );
        f
    };
    let out = build(true, &[]);
    assert!(out.generation.groups.find("group/auto-x").is_none());
    assert_eq!(ids(&out.run("team").unwrap()), ["a"]);
    assert!(out.run("codex/x").is_err());
    let off = build(false, &["codex"]);
    assert!(off.generation.groups.find("group/auto-x").is_some());
    assert_eq!(ids(&off.run("group/auto-x").unwrap()), ["a"]);
    let mut f = build(true, &["codex"]);
    for name in ["team", "group/auto-x"] {
        let p = f.run(name).unwrap();
        assert_eq!(p.order.len(), 2);
        assert!(p.order.iter().any(|c| c.row.key == "codex@ok"));
        assert!(p.order.iter().any(|c| c.provider.id == "a"));
        assert_eq!(
            p.left.iter().map(|l| l.detail.as_str()).collect::<Vec<_>>(),
            ["account disabled", "account expired"]
        );
    }
    assert_eq!(ids(&f.run("codex~x").unwrap()), ["codex"]);
    f.readings.accounts.clear();
    assert_eq!(ids(&f.run("team").unwrap()), ["a"]);
}

#[test]
fn account_scope_is_applied_before_any_explanation() {
    let mut f = Fixture::sample(json!([{"id":"team","members":["a/y","b/z"]}]));
    f.readings
        .accounts
        .insert("a".into(), vec![login("private"), login("public")]);
    let mut who = identity();
    who.models = vec!["a/y".into()];
    who.accounts = vec!["a/public".into()];
    let mut v = f.view();
    v.identity = Some(&who);
    let run = |q: &Query<'_>| plan(&f.generation, &mut Scheduler::default(), &v, q);
    let p = run(&query("a/y")).unwrap();
    assert_eq!(p.order.len(), 1);
    assert_eq!(p.order[0].row.key, "a@public");
    assert!(p.left.is_empty());
    for (model, pin, status) in [
        ("b/z", "", 403),
        ("group/team", "", 403),
        ("a/y", "label-private", 404),
        ("unrecognized", "", 404),
    ] {
        let mut q = query(model);
        q.pin = pin;
        let err = run(&q).err().unwrap();
        assert_eq!(err.status, status);
        for hidden in ["b/z", "private", "group/team"] {
            assert!(!format!("{err:?}").contains(hidden));
        }
    }
}
#[test]
fn hold_reasons_and_pinning() {
    let mut f = Fixture::sample(json!([]));
    f.readings.accounts.insert(
        "a".into(),
        vec![
            Account {
                expires_ms: Some(0),
                ..login("expired")
            },
            Account {
                disabled: true,
                ..login("disabled")
            },
            Account {
                models: Some(vec!["x".into()]),
                ..login("barred")
            },
            Account {
                listed: Some(vec!["x".into()]),
                ..login("missing")
            },
            login("ok"),
            login("other"),
        ],
    );
    let p = f.run("a/y").unwrap();
    assert_eq!(
        p.left.iter().map(|l| l.detail.as_str()).collect::<Vec<_>>(),
        [
            "account expired",
            "account disabled",
            "barred",
            "not listed"
        ]
    );
    assert_eq!(p.unlisted[0].row.key, "a@missing");
    let mut q = query("a/y");
    q.pin = "LABEL-other";
    let p = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q).unwrap();
    assert_eq!(p.order.len(), 1);
    assert_eq!(p.order[0].row.key, "a@other");
    assert!(p.unlisted.is_empty() && p.left.is_empty());
    q.pin = "label-missing";
    let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
        .err()
        .unwrap();
    assert_eq!(
        (e.status, e.message.as_str()),
        (400, "X-Magpie-Account: label-missing's plan doesn't list y")
    );
}
#[test]
fn budget_and_recovery() {
    let mut f = Fixture::sample(json!([]));
    f.readings.budgets.insert(
        "a".into(),
        Budget {
            period: "day".into(),
            limit: 5.,
            spent: 4.,
            flight: 1.,
            renew_ms: Some(3_600_000),
            ..Default::default()
        },
    );
    let e = f.refusal("a/y");
    assert_eq!(
        (e.status, e.retry_after, e.recover_at_ms),
        (429, Some(3601), Some(3_600_000))
    );
    assert_eq!(
        e.message,
        "budget reached: every provider that serves \"a/y\" has spent a budget set on it in magpie — a has spent $4.00 of the $5.00 daily budget set on it, with requests under way held at $1.00 more, as magpie's usage estimates this computer's calls to it, until 01:00 UTC+0. The spend is magpie's local estimate. magpie uses the provider again once that period renews; raise or lift the provider's budget in magpie (Providers → the provider → Budget, or magpie provider budget), or add a fallback"
    );
    f.readings.budgets.get_mut("a").unwrap().unread = true;
    let e = f.refusal("a/y");
    assert_eq!(e.retry_after, Some(61));
    assert!(e.message.starts_with("budget unknown:"));
    let mut v = f.view();
    v.planning.now = Timestamp::from_second(3600).unwrap();
    let e = plan(&f.generation, &mut Scheduler::default(), &v, &query("a/y"))
        .err()
        .unwrap();
    assert_eq!(
        (e.status, e.retry_after, e.recover_at_ms),
        (429, Some(61), Some(3_660_000))
    );
    f.readings.budgets.get_mut("a").unwrap().unread = false;
    let mut v = f.view();
    v.planning.now = Timestamp::from_second(3600).unwrap();
    assert_eq!(
        ids(&plan(&f.generation, &mut Scheduler::default(), &v, &query("a/y")).unwrap()),
        ["a"]
    );
}
#[test]
fn strict_owner_and_credit_refusal() {
    let mut f = Fixture::sample(
        json!([{"id":"team","members":["b/z","a/y"],"affinity":"strict","routing":"order"}]),
    );
    f.readings.accounts.insert("a".into(), vec![login("owner")]);
    let owner = f.run("a/y").unwrap().order.remove(0);
    let table = Affinity::default();
    let session = Session::identify(&Default::default(), b"{}", &Request::default());
    let key = session.key("", "group/team");
    table.remember(
        key,
        &owner,
        Completion {
            now: 0,
            turn: 1,
            usage: &Usage::default(),
            stood_in: false,
        },
    );
    f.readings.allowances.insert(
        "a@owner".into(),
        Allowance {
            limits: vec![Limit {
                used: 100.,
                resets: Some(Timestamp::from_second(55).unwrap()),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    f.readings.caps.insert(
        "a@owner".into(),
        Cap {
            percent: 85,
            ..Default::default()
        },
    );
    let run = |f: &Fixture| {
        let mut v = f.view();
        v.session = Some((&session, &table));
        plan(&f.generation, &mut Scheduler::default(), &v, &query("team"))
    };
    let p = run(&f).unwrap();
    assert_eq!(ids(&p), ["a"]);
    assert_eq!(p.affinity.unwrap().why, "strict");
    f.readings.caps.insert(
        "a@owner".into(),
        Cap {
            no_credits: true,
            ..Default::default()
        },
    );
    let e = run(&f).err().unwrap();
    assert_eq!((e.status, e.retry_after), (429, Some(56)));
    assert!(e.message.contains("Stays: Strict"));
    f.readings.caps.get_mut("a@owner").unwrap().percent = 85;
    f.readings.allowances.get_mut("a@owner").unwrap().limits[0].used = 95.;
    assert_eq!(ids(&run(&f).unwrap()), ["a"]);
    f.readings.allowances.get_mut("a@owner").unwrap().limits[0].used = 100.;
    let e = run(&f).err().unwrap();
    assert_eq!((e.status, e.retry_after), (429, Some(56)));
    assert!(e.message.contains("Stays: Strict"));
    f.readings.caps.get_mut("a@owner").unwrap().percent = 0;
    let mut shared = Fixture::sample(
        json!([{"id":"team","members":["a/y","a/x","b/z"],"affinity":"strict","routing":"order"}]),
    );
    shared.readings = f.readings;
    let e = run(&shared).err().unwrap();
    assert_eq!(e.left.len(), 2);
    assert_eq!(e.message.matches("label-owner").count(), 1);
}
#[test]
fn unread_credits_policy_does_not_trigger_the_ordinary_cap_group_fallback() {
    let mut f = Fixture::sample(json!([{"id":"team","members":["a/y","b/z"],"routing":"order"}]));
    f.readings.accounts.insert("a".into(), vec![login("owner")]);
    f.readings.caps.insert(
        "a@owner".into(),
        Cap {
            percent: 85,
            unread: "current subscription usage is unavailable".into(),
            ..Default::default()
        },
    );
    let ordinary = f.run("a/y").unwrap();
    assert_eq!(ids(&ordinary), ["b"]);
    f.readings.caps.get_mut("a@owner").unwrap().no_credits = true;
    let held = f.refusal("a/y");
    assert_eq!(held.status, 429);
    assert_eq!(held.left[0].detail, "credits unread");
    assert!(held.message.contains("set not to spend its credits"));
    assert!(!held.message.contains("Check usage near the cap"));
}

#[test]
fn only_an_exhausted_credits_hold_without_an_ordinary_cap_can_recover_week() {
    let mut f = Fixture::sample(json!([{"id":"team","members":["a/y","b/z"],"routing":"order"}]));
    f.readings.accounts.insert("a".into(), vec![login("owner")]);
    f.readings.codex_week_resets.insert("a@owner".into());
    f.readings.allowances.insert(
        "a@owner".into(),
        Allowance {
            limits: vec![Limit {
                used: 100.,
                resets: Some(Timestamp::from_second(55).unwrap()),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    f.readings.caps.insert(
        "a@owner".into(),
        Cap {
            percent: 85,
            no_credits: true,
            ..Default::default()
        },
    );
    let mixed = f.run("a/y").unwrap();
    assert_eq!(ids(&mixed), ["b"]);
    assert!(mixed.week_held.is_empty());

    f.readings.caps.get_mut("a@owner").unwrap().percent = 0;
    let exhausted = f.run("team").unwrap();
    assert_eq!(ids(&exhausted), ["b"]);
    assert_eq!(exhausted.week_held.len(), 1);
    assert_eq!(exhausted.week_held[0].row.key, "a@owner");

    f.readings.caps.get_mut("a@owner").unwrap().unread = "fixture reading unavailable".into();
    let unread = f.run("team").unwrap();
    assert_eq!(ids(&unread), ["b"]);
    assert!(unread.week_held.is_empty());
}

#[test]
fn only_one_recovering_probe() {
    let mut f = Fixture::sample(json!([{"id":"both","members":["a/x","b/x"],"routing":"order"}]));
    f.cool("a", 60);
    f.cool("b", 30);
    let p = f.run("both").unwrap();
    assert_eq!(ids(&p), ["b"]);
    assert_eq!(
        (p.left[0].reason, p.left[0].until_ms),
        (Skip::Cooling, Some(60_000))
    );
    assert_eq!(p.order[0].row.rest.as_ref().unwrap().until.as_second(), 30);
    assert_eq!(p.cooling.len(), 1);
    assert_eq!(p.cooling[0].provider.id, "a");
    assert_eq!(
        p.cooling[0].row.rest.as_ref().unwrap().until.as_second(),
        60
    );
}
#[test]
fn provider_fallback_and_key_exclusions() {
    let mut p = provider("a", &["x"]);
    p.routing.insert(
        "fallback".into(),
        serde_json::from_str(r#"["group/spare","b/y","a/x"]"#).unwrap(),
    );
    p.add_key("alternate", Some("second".into())).unwrap();
    p.keys[0].enabled = false;
    let f = Fixture::build(
        vec![p, provider("b", &["y"])],
        json!({"groups":[{"id":"spare","members":["a/x","b/y"]}]}),
        Preferences::default(),
    );
    let p = f.run("a/x").unwrap();
    assert_eq!(ids(&p), ["a", "b"]);
    assert_eq!(p.left[0].reason, Skip::Disabled);
    assert!(p.order[1].fallback);
    assert_eq!(p.order[1].row.member.via[0].id, "spare");
}
#[test]
fn disabled_and_paused_refusals() {
    let f = Fixture::build(
        vec![provider("a", &["x", "y"])],
        json!({"groups":[{"id":"off","disabled":true,"name":"Off","members":["a/x"]},{"id":"pause","members":["a/x"],"rules":[{"use":"a/x","agents":["cli"],"pause":true}]},{"id":"empty","name":"Empty","match":["none/*"]}]}),
        Preferences {
            disabled_models: vec!["a/y".into()],
            ..Default::default()
        },
    );
    let e = f.refusal("a/y");
    assert_eq!(e.status, 403);
    assert!(e.message.contains("matches \"a/y\""));
    assert!(
        f.refusal("group/off")
            .message
            .contains("Off is switched off")
    );
    assert!(
        f.refusal("group/empty")
            .message
            .contains("patterns (none/*)")
    );
    let mut v = f.view();
    v.facts.agent = "cli".into();
    let e = plan(
        &f.generation,
        &mut Scheduler::default(),
        &v,
        &query("pause"),
    )
    .err()
    .unwrap();
    assert_eq!(e.status, 503);
    assert_eq!(e.left[0].reason, Skip::Paused);
    assert!(e.message.contains("rule 1: agent cli"));
}
#[test]
fn window_overrides_and_stop_before_fallback() {
    let mut a = provider("a", &["x", "codex-auto-review"]);
    a.routing.insert(
        "fallback".into(),
        serde_json::from_str(r#"["b/y"]"#).unwrap(),
    );
    a.billing
        .insert("capStop".into(), serde_json::from_str("true").unwrap());
    let mut f = Fixture::build(
        vec![a, provider("b", &["y"])],
        json!({}),
        Preferences::default(),
    );
    f.readings.accounts.insert("a".into(), vec![login("first")]);
    f.readings.caps.insert(
        "a@first".into(),
        Cap {
            percent: 95,
            windows: [("week".into(), 75)].into(),
            ..Default::default()
        },
    );
    f.readings.allowances.insert(
        "a@first".into(),
        Allowance {
            limits: vec![
                Limit {
                    name: "Week".into(),
                    used: 80.,
                    resets: Some(Timestamp::from_second(120).unwrap()),
                    ..Default::default()
                },
                Limit {
                    name: "Day".into(),
                    used: 91.,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    let e = f.refusal("a/x");
    assert_eq!((e.status, e.retry_after), (429, Some(121)));
    assert!(
        e.message
            .contains("80% of a usage window, past its 75% cap")
    );
    assert_eq!(ids(&f.run("a/codex-auto-review").unwrap()), ["a", "b"]);
    f.readings.accounts.get_mut("a").unwrap()[0].plan = "free".into();
    assert_eq!(f.refusal("a/codex-auto-review").status, 429);
}
#[test]
fn rule_facts_for_all_protocols() {
    let f = Fixture::sample(
        json!([{"id":"team","routing":"order","members":["a/y","b/z"],"rules":[{"use":"b/z","tokens":3}]}]),
    );
    for (protocol, body) in [
        (
            Protocol::Chat,
            r#"{"model":"team","messages":[{"role":"user","content":"twelve bytes"}]}"#,
        ),
        (
            Protocol::Messages,
            r#"{"model":"team","max_tokens":32,"messages":[{"role":"user","content":"twelve bytes"}]}"#,
        ),
        (
            Protocol::Responses,
            r#"{"model":"team","input":"twelve bytes"}"#,
        ),
        (
            Protocol::Gemini,
            r#"{"contents":[{"parts":[{"text":"twelve bytes"}]}]}"#,
        ),
    ] {
        let req = parse(protocol, body.as_bytes()).unwrap();
        let q = Query {
            request: Some(&req),
            protocol,
            ..query("team")
        };
        let p = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q).unwrap();
        assert_eq!(ids(&p), ["b", "a"]);
        assert_eq!(p.rules[0].decision.hit.number, 1);
    }
}
#[test]
fn pin_provider_case_preserves_the_listed_target_during_cooldown() {
    let mut f = Fixture::build(
        vec![provider("P", &["x"]), provider("p", &["x"])],
        json!({"groups":[{"id":"pair","members":["P/x","p/x"]}]}),
        Preferences::default(),
    );
    let id = f.generation.providers.get("P").unwrap().keys[0].legacy_fingerprint();
    let upper = format!("P/{id}");
    let lower = format!("p/{id}");
    f.cool("P", 60);
    let select = |model: &str, pin: &str| {
        let q = Query {
            pin,
            ..query(model)
        };
        plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
            .map(|p| p.order[0].provider.id.clone())
            .map_err(|e| e.status)
    };
    assert_eq!(select("pair", &lower), Ok("p".into()));
    assert_eq!(
        [select("p/x", &upper), select("pair", &upper)],
        [Err(404), Err(429)]
    );
}

#[test]
fn unknown_and_pinned_cooldown() {
    let mut f = Fixture::sample(json!([]));
    let e = f.refusal("claude-opus");
    assert_eq!(e.status, 404);
    assert!(e.message.contains("did you mean a/claude-opus-4.6?"));
    f.cool("a", 60);
    let mut q = query("a/x");
    q.pin = "a";
    let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
        .err()
        .unwrap();
    assert_eq!(
        (e.status, e.recover_at_ms, e.retry_after),
        (429, Some(60000), None)
    );
    assert!(
        e.message
            .ends_with("; no other account is tried in its place")
    );
    q.pin = "unknown";
    let e = plan(&f.generation, &mut Scheduler::default(), &f.view(), &q)
        .err()
        .unwrap();
    assert_eq!(e.status, 404);
    assert!(
        e.message
            .starts_with("X-Magpie-Account: no account \"unknown\" serves this model")
    );
    assert!(e.message.contains("its accounts are"));
}
#[path = "plan/preview.rs"]
mod preview;
