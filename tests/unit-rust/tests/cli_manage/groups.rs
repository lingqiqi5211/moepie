use super::*;
use moepie_core::routes::groups::{Group, GroupFile};

fn group(s: &TestSandbox) -> Group {
    GroupFile::open(&s.path("v2/groups.json"))
        .unwrap()
        .snapshot()
        .groups[0]
        .clone()
}
fn rejected(s: &TestSandbox, commands: &[&str]) {
    let path = s.path("v2/groups.json");
    let before = fs::read(&path).unwrap();
    for cmd in commands {
        let result = run(s.home(), &cmd.split_whitespace().collect::<Vec<_>>());
        assert!(result.is_err(), "{cmd}: {result:?}");
        assert_eq!(fs::read(&path).unwrap(), before, "{cmd}");
    }
}
#[test]
fn unlisted_decision_members_follow_provider_enablement_and_survive_edits() {
    let s = fixture();
    seed(&s);
    let mut judge = ProviderSettings::new("judge");
    judge.decide = Some("http://127.0.0.1:12345/decide".into());
    judge.models = vec!["manual".into()];
    judge.add_key("synthetic-judge", None).unwrap();
    providers(&s).insert(judge).unwrap();
    let added = run(
        s.home(),
        &[
            "group",
            "add",
            "Judges",
            "models=judge/unlisted,judge/manual",
        ],
    );
    assert!(added.is_ok(), "{added:?}");
    assert_eq!(group(&s).members, ["judge/unlisted", "judge/manual"]);
    rejected(
        &s,
        &[
            "group set judges models+=relay/a",
            "group add Mixed models=relay/a,judge/other",
            "group add Ordinary models=relay/other",
        ],
    );
    invoke(&s, "provider off judge");
    rejected(&s, &["group set judges models+=judge/another"]);
    invoke(
        &s,
        "group set judges name=Review models=judge/unlisted,judge/manual",
    );
    let edited = group(&s);
    assert_eq!(edited.name, "Review");
    assert_eq!(edited.members, ["judge/unlisted", "judge/manual"]);
}

#[test]
fn fallback_uses_the_same_targets_as_routing() {
    let s = fixture();
    seed(&s);
    let mut p = ProviderSettings::new("hidden");
    p.endpoints.chat = Some("https://other.invalid/v1".into());
    p.add_key("synthetic-hidden", None).unwrap();
    p.models = vec!["a".into()];
    providers(&s).insert(p).unwrap();
    invoke(&s, "group add Backup models=relay/b");
    invoke(&s, "group auto on");
    invoke(&s, "provider listed hidden no");
    invoke(&s, "provider fallback relay group/backup auto/a hidden/a");
    let path = s.path("v2/providers.json");
    let before = fs::read(&path).unwrap();
    assert!(invoke(&s, "provider fallback relay").contains("group/backup → auto/a → hidden/a"));
    assert!(
        run(
            s.home(),
            &["provider", "fallback", "relay", "group/group/backup"]
        )
        .is_err()
    );
    assert_eq!(fs::read(path).unwrap(), before);
}
#[test]
fn group_edits_keep_references_and_reject_invalid_changes() {
    let s = fixture();
    seed(&s);
    assert!(invoke(&s, "groups").contains("No routing groups"));
    invoke(
        &s,
        "group new Team models=magpie/relay/a,B strategy=weighted weights=a=3,b=2 stays=never-move context=min levels=high,low listed=no tag=pool",
    );
    let g = group(&s);
    assert_eq!(g.id, "team");
    assert_eq!(g.members, ["relay/a", "relay/b"]);
    assert_eq!(g.weight("relay/a"), 3);
    assert_eq!(g.routing, "weight");
    assert_eq!(g.affinity, "strict");
    assert_eq!(g.context, -1);
    assert_eq!(g.levels, ["low", "high"]);
    assert!(g.unlists);
    assert_eq!(g.family, "pool");
    let listing = invoke(&s, "group team");
    for text in [
        "\tweight\tstrict\t2 models\n",
        "relay/a · weight 3",
        "family=pool",
        "listed=no",
        "context=-1",
    ] {
        assert!(listing.contains(text), "{listing}");
    }
    assert!(
        !listing.contains(":fast")
            && !listing.contains(" · found")
            && !listing.contains(" · removed")
    );
    invoke(&s, "group pick group/team B");
    assert_eq!(group(&s).pick, "relay/b");
    assert!(invoke(&s, "group show Team").contains("relay/b · picked"));
    invoke(
        &s,
        "group edit team name=Main context=128k routing=round-robin listed=yes weights=",
    );
    assert_eq!(group(&s).context, 128000);
    assert_eq!(group(&s).routing, "rotate");
    assert_eq!(group(&s).id, "team");
    assert_eq!(group(&s).weight("relay/b"), 1);
    invoke(&s, "group clone main Other");
    invoke(&s, "group set other models=group/team");
    rejected(
        &s,
        &[
            "group set team id=new",
            "group add Next id=team models=a",
            "group rm team",
            "group set team models+=group/other",
            "group set team models=absent",
            "group pick main absent",
            "group set main levels=invalid",
            "group set main weight=a=1001",
            "group set team stays=wrong",
            "group set team listed=on",
            "group set team models-=a,b",
        ],
    );
    invoke(&s, "group delete team other");
    assert!(!invoke(&s, "groups").contains("group/team"));
}
#[test]
fn rules_resolve_members_validate_time_and_prune_removed_targets() {
    let s = fixture();
    seed(&s);
    invoke(&s, "group add Team members=a:high,b");
    invoke(
        &s,
        "group rule add team use=a,b images tokens=2k use-effort=high",
    );
    invoke(
        &s,
        "group rules new team pause=b hours=9:00-11:05@UTC days=fri-mon at=1",
    );
    let g = group(&s);
    let time = g.rules[0].time.as_ref().unwrap();
    assert!(g.rules[0].pause);
    assert_eq!(time.zone, "UTC");
    assert_eq!(time.from, "09:00");
    assert_eq!(time.days, ["mon", "fri", "sat", "sun"]);
    assert_eq!(g.rules[1].uses(), ["relay/a:high", "relay/b"]);
    let listing = invoke(&s, "group rule team");
    assert!(
        listing.contains("pause relay/b") && listing.contains("relay/a:high, relay/b at high"),
        "{listing}"
    );
    assert_eq!(g.rules[1].tokens, 2000);
    invoke(&s, "group rule move team 1 2");
    assert!(group(&s).rules[1].pause);
    invoke(&s, "group rule rm team 2");
    invoke(&s, "group set team members-=a:high");
    assert_eq!(group(&s).rules[0].uses(), ["relay/b"]);
    invoke(
        &s,
        "group rule add team use=b intent=coding classifier=relay/b",
    );
    invoke(&s, "group rule classifier team relay/a");
    assert_eq!(group(&s).classifier, "relay/a");
    invoke(&s, "group rule add team use=b thinking");
    invoke(&s, "group rule add team use=b reasoning=high");
    let rules = group(&s).rules;
    assert_eq!(rules[2].effort, "on");
    assert_eq!(rules[3].effort, "high");
    rejected(
        &s,
        &[
            "group rule rm team 0",
            "group rule mv team 1 5",
            "group rule add team use=a images",
            "group rule add team use=b",
            "group rule add team pause=b images",
            "group rule add team use=b tz=UTC",
            "group rule add team use=b time=25:00-00:00",
            "group rule add team use=b days=xyz",
            "group rule add team use=b images at=0",
            "group rule add team use=b images folders=,",
            "group rule add team use=b days=",
            "group rule add team use=b time=-11:00",
        ],
    );
}
#[test]
fn spaced_selection_distinguishes_offered_models_from_current_members() {
    use moepie_core::catalog::{Live, LiveCache, Model};
    let s = fixture();
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some("https://relay.example/v1".into());
    p.add_key("synthetic-group", None).unwrap();
    providers(&s).insert(p).unwrap();
    LiveCache::new(&s.path("v2"), "relay")
        .store(Live {
            models: ["a", "b", "a b"]
                .into_iter()
                .map(|id| Model {
                    id: id.into(),
                    ..Default::default()
                })
                .collect(),
            fetched_at: Some(now().to_string()),
            ..Default::default()
        })
        .unwrap();
    run(s.home(), &["group", "add", "Team", "models=a b"]).unwrap();
    assert_eq!(group(&s).members, ["relay/a b"]);
    invoke(&s, "group set team models=a,b");
    run(
        s.home(),
        &["group", "set", "team", "models-=a b", "models+=b"],
    )
    .unwrap();
    assert_eq!(group(&s).members, ["relay/b"]);
    rejected(
        &s,
        &[
            "group add id=team models=b",
            "group set team",
            "group auto off extra",
            "group rm",
        ],
    );
}

#[test]
fn pattern_edits_only_prune_rules_whose_target_disappears() {
    let s = fixture();
    seed(&s);
    invoke(&s, "group add Team models=relay/a*,relay/b");
    invoke(&s, "group rule add team use=a images");
    invoke(&s, "group set team models=relay/a*,relay/b");
    assert_eq!(group(&s).rules.len(), 1);
    invoke(&s, "group set team models-=relay/a*");
    assert!(group(&s).rules.is_empty());
    assert_eq!(group(&s).members, ["relay/b"]);
}
#[test]
fn fast_members_keep_rules_and_accept_pick_and_weight_in_one_edit() {
    let s = fixture();
    let mut p = ProviderSettings::from_preset("openai", None).unwrap();
    p.add_key("synthetic-openai", None).unwrap();
    p.models = vec!["gpt-5".into()];
    providers(&s).insert(p).unwrap();
    invoke(&s, "group add Team models=openai/gpt-5");
    invoke(&s, "group rule add team use=gpt-5 images");
    invoke(
        &s,
        "group set team models=openai/gpt-5:fast pick=gpt-5 weight=gpt-5=3",
    );
    let g = group(&s);
    assert_eq!(g.fast, ["openai/gpt-5"]);
    assert_eq!(g.pick, "openai/gpt-5");
    assert_eq!(g.weight(&g.pick), 3);
    assert_eq!(g.rules.len(), 1);
}
#[test]
fn catalog_lists_public_groups_in_place_of_hidden_members() {
    let s = fixture();
    seed(&s);
    invoke(&s, "group add Team models=relay/a listed=no");
    invoke(&s, "group add Empty models=absent/*");
    let text = invoke(&s, "models");
    assert!(
        text.contains("group/team") && text.contains("relay/b"),
        "{text}"
    );
    assert!(
        !text.contains("relay/a") && !text.contains("group/empty"),
        "{text}"
    );
    let mut p = ProviderSettings::new("other");
    p.endpoints.chat = Some("https://elsewhere.invalid/v1".into());
    p.models = vec!["b".into()];
    p.add_key("synthetic-second", None).unwrap();
    providers(&s).insert(p).unwrap();
    invoke(&s, "group auto on");
    let text = invoke(&s, "models");
    assert!(text.lines().any(|l| l.starts_with("auto/b\t")), "{text}");
    assert!(!text.contains("group/auto-b"), "{text}");
}
#[test]
fn hidden_auto_ids_are_not_available_for_new_groups() {
    let s = fixture();
    seed(&s);
    let store = GroupFile::open(&s.path("v2/groups.json")).unwrap();
    let mut c = (*store.snapshot()).clone();
    let rev = c.revision();
    c.groups.push(Group {
        id: "auto-absent".into(),
        name: "Absent".into(),
        hidden: true,
        ..Default::default()
    });
    store.replace(&rev, c).unwrap();
    invoke(&s, "group add Later models=relay/b");
    rejected(&s, &["group add Another id=auto-absent models=relay/a"]);
}
#[test]
fn saved_patterns_report_current_matches_without_persisting_them() {
    let s = fixture();
    seed(&s);
    let out = invoke(&s, "group add Listed models=relay/*");
    assert!(
        out.contains("2 models") && out.contains("relay/a · matched"),
        "{out}"
    );
    assert!(group(&s).members.is_empty());
}
#[test]
fn patterns_and_automatic_groups() {
    let s = fixture();
    seed(&s);
    invoke(&s, "group add Match models=relay/*");
    assert_eq!(group(&s).patterns, ["relay/*"]);
    let listed = invoke(&s, "group Match");
    assert!(
        listed.contains("2 matches") && listed.contains("relay/a · matched"),
        "{listed}"
    );
    assert!(listed.contains("\tauto\t"), "{listed}");
    rejected(
        &s,
        &[
            "group set match models-=a",
            "group set match models-=relay/b*",
            "group auto skip missing",
        ],
    );
    invoke(&s, "group set match models+=a models-=relay/*");
    assert_eq!(group(&s).members, ["relay/a"]);
    assert!(invoke(&s, "group found skip relay").contains("skip relay"));
    assert!(invoke(&s, "group auto skip").contains("skip relay"));
    invoke(&s, "group auto skip none");
    assert!(!invoke(&s, "group auto").contains("relay"));
    assert!(invoke(&s, "group auto off").contains("groups off"));
    assert!(invoke(&s, "group auto on").contains("groups on"));
    assert!(!invoke(&s, "group tpl").is_empty());
}
