use moepie_core::providers::ProviderSet;

fn empty() -> ProviderSet {
    ProviderSet {
        version: ProviderSet::VERSION,
        providers: vec![],
    }
}

#[test]
fn direct_links_dispatch_only_from_the_registered_schemes_and_exact_origin() {
    use moepie_cli::{Command, management::Commands, parse::parse};
    use moepie_core::providers::import::is_link;
    for prefix in [
        "magpie://import?",
        "MaGpIe://import?",
        "MaGpIe:import?",
        "magpie:import?",
        "MoEpIe:import?",
        "MoEpIe://import?",
        "https://usemagpie.ai/import#",
        "HtTpS://UseMagpie.AI/import#",
        "https://USEMAGPIE.AI/import#MAGPIE://import?",
    ] {
        let link = format!("{prefix}name=Relay&chat=https://relay.example&key=synthetic-private");
        assert!(is_link(&link));
        let cli = parse(vec![link.clone().into(), "-y".into()]).unwrap();
        assert!(
            matches!(cli.command, Command::Management(Commands::Import { link: ref url, yes:true }) if url==&link)
        );
        assert_eq!(empty().parse_import(&link).unwrap().id, "relay");
        let help = parse(vec![link.into(), "--help".into()]).unwrap_err();
        assert_eq!(help.code, 0);
        assert!(!help.text.contains("synthetic-private"));
    }
    assert!(!is_link("magpie:import.evil?key=synthetic-private"));
    assert!(!is_link("magpie:other?key=synthetic-private"));
    for origin in [
        "https://usemagpie.ai.evil.com",
        "https://evil.com/usemagpie.ai",
        "https://user@usemagpie.ai",
        "https://usemagpie.ai:443",
        "http://usemagpie.ai",
    ] {
        let link = format!("{origin}/import#key=synthetic-private");
        assert!(!is_link(&link));
        assert!(empty().parse_import(&link).is_err());
        let e = parse(vec![link.into()]).unwrap_err();
        assert_eq!(e.code, 2);
        assert!(!e.text.contains("synthetic-private"));
    }
}

#[test]
fn reserved_ids_are_rejected_before_slugging_or_allocating() {
    use moepie_core::providers::ProviderSettings;
    for (id, encoded) in [("auto", "auto"), ("a#b", "a%23b"), ("a@b", "a%40b")] {
        let mut p = ProviderSettings::new(id);
        p.endpoints.chat = Some("https://relay.invalid/v1".into());
        assert!(empty().prepare_add(&mut p).is_err(), "{id}");
        assert!(
            empty()
                .parse_import(&format!("magpie://import?preset=deepseek&id={encoded}"))
                .is_err(),
            "{id}"
        );
    }
    assert!(
        empty()
            .parse_import("magpie://import?name=auto&chat=https://relay.invalid/v1")
            .is_err()
    );
    let mut p = ProviderSettings::new("");
    p.name = "本地测试".into();
    p.endpoints.chat = Some("http://127.0.0.1:8080/v1".into());
    empty().prepare_add(&mut p).unwrap();
    assert_eq!(p.id, "custom");
    let mut set = empty();
    set.providers.push(p);
    let mut q = ProviderSettings::new("");
    q.name = "决策服务".into();
    q.decide = Some("https://decision.invalid/v1".into());
    set.prepare_add(&mut q).unwrap();
    assert_eq!(q.id, "custom-2");
}
#[test]
fn wrapped_import_accepts_a_query_or_one_direct_link_only() {
    for fragment in [
        "https://evil.invalid/phish=1&preset=deepseek",
        "=bad&preset=deepseek",
        "invalid&preset=deepseek",
        "https://usemagpie.ai/import#preset=deepseek",
        "preset=deepseek&key=example#extra",
        "magpie://import?preset=deepseek#extra",
    ] {
        assert!(
            empty()
                .parse_import(&format!("https://usemagpie.ai/import#{fragment}"))
                .is_err(),
            "{fragment}"
        );
    }
    assert_eq!(
        empty()
            .parse_import("https://usemagpie.ai/import#name=Custom&chat=https://relay.invalid/v1")
            .unwrap()
            .id,
        "custom"
    );
}
#[test]
fn import_requires_an_exact_https_origin_without_even_default_ports() {
    let set = empty();
    let payload = "name=Relay&chat=https://relay.example/v1&key=synthetic-import";
    for origin in ["https://usemagpie.ai", "HTTPS://USEMAGPIE.AI"] {
        let p = set
            .parse_import(&format!("{origin}/import#{payload}"))
            .unwrap();
        assert_eq!(p.id, "relay");
        assert_eq!(p.keys[0].secret(), "synthetic-import");
    }
    for origin in [
        "http://usemagpie.ai",
        "https://usemagpie.ai.evil.com",
        "https://@usemagpie.ai",
        "https://me@usemagpie.ai",
        "https://usemagpie.ai:443",
        "https://usemagpie.ai:80",
        "https://usemagpie.ai/..",
        "https://usemagpie.ai.",
        "https://usemagpie.ai\\@other.example",
    ] {
        assert!(
            set.parse_import(&format!("{origin}/import#{payload}"))
                .is_err(),
            "{origin}"
        );
    }
}

#[test]
fn import_checks_the_base_and_keeps_subscription_ids_free() {
    let mut set = empty();
    for base in [
        "https://u@relay.example",
        "http://relay.example",
        "https://relay.example?foo",
        "https://relay.example%23foo",
        "file:///tmp",
        "https:///",
        "",
        "http://169.254.169.254",
    ] {
        assert!(
            set.parse_import(&format!("magpie://import?name=test&chat={base}"))
                .is_err(),
            "{base}"
        );
    }
    for base in [
        "http://localhost",
        "http://[::1]",
        "http://127.0.0.1",
        "http://10.0.1.2",
        "http://box.local",
        "https://relay.example",
    ] {
        let p = set
            .parse_import(&format!("moepie://import?name=Claude&chat={base}"))
            .unwrap();
        assert_eq!(p.id, "claude-2");
    }
    let link = "magpie:import?name=Claude&responses=https://relay.example&models=a,,b";
    set.providers.push(set.parse_import(link).unwrap());
    let p = set.parse_import(link).unwrap();
    assert_eq!(p.id, "claude-3");
    assert_eq!(p.models, ["a", "b"]);
    assert_eq!(
        set.parse_import(&format!("{link}&id=claude-2")).unwrap().id,
        "claude-2"
    );
}

#[test]
fn add_matches_normalized_authorities_and_preserves_distinct_credentials() {
    use moepie_core::providers::{ProviderError, ProviderSettings};
    let mut set = empty();
    let mut first = ProviderSettings::new("");
    first.name = "中转".into();
    first.endpoints.chat = Some("https://api.relay.example/v1".into());
    first.add_key("synthetic-one", None).unwrap();
    set.prepare_add(&mut first).unwrap();
    assert_eq!(first.id, "relay");
    set.providers.push(first.clone());
    let mut next = first.clone();
    next.endpoints.chat = Some("https://API.RELAY.example:443/v2".into());
    assert_eq!(set.prepare_add(&mut next), Err(ProviderError::Exists));
    let mut next = first;
    next.headers.insert("x-region".into(), "alternate".into());
    set.prepare_add(&mut next).unwrap();
    assert_eq!(next.name, "中转 2");
    assert_eq!(next.id, "relay-2");
}

#[test]
fn import_limits_and_rejection_do_not_expose_link_contents() {
    let set = empty();
    let themed = set.parse_import("magpie://import?name=Relay&catalog=DeepSeek&chat=https://relay.example&website=https://docs.example&keys=http://keys.example").unwrap();
    assert_eq!(themed.discovery["catalog"].get(), "\"deepseek\"");
    assert!(themed.display.contains_key("website") && !themed.display.contains_key("keysUrl"));
    let base = "magpie://import?preset=deepseek";
    for suffix in [
        "&id=magpie",
        "&icon=http://relay.example",
        "&icon=https://localhost",
        "&key=synthetic%0Dsecret",
        "&key=%FF",
        "&region=unknown",
        &format!("&key={}", "a".repeat(4097)),
        &"&a=b".repeat(64),
        &format!("&a={}", "a".repeat(65536)),
    ] {
        let err = set
            .parse_import(&format!("{base}{suffix}"))
            .err()
            .expect("bad link");
        assert!(!err.to_string().contains("synthetic"));
    }
    for bad in [
        "magpie://import?preset=google-vertex",
        "magpie://other?preset=deepseek",
        "magpie://import?name=relay",
        "magpie://import?chat=https://relay.example",
    ] {
        assert!(set.parse_import(bad).is_err());
    }
    let p = set
        .parse_import(&format!(
            "{base}&name={}&models={}",
            "界".repeat(30),
            (0..201)
                .map(|i| format!("m{i}"))
                .collect::<Vec<_>>()
                .join(",")
        ))
        .unwrap();
    assert_eq!(p.name.len(), 78);
    assert_eq!(p.models.len(), 200);
}

#[test]
fn import_normalizes_custom_and_preset_display_names() {
    let name = "++Re%1B%5B2J%07la%0Dy%0A++L%C2%85ab%09We%7Fst%C2%A0";
    let set = empty();
    let names = ["chat=https://relay.invalid/v1", "preset=deepseek"].map(|fields| {
        set.parse_import(&format!("magpie://import?{fields}&name={name}"))
            .map(|p| (p.name, p.id))
    });
    assert_eq!(
        names,
        [
            Ok(("Re[2Jlay Lab West".into(), "re-2jlay-lab-west".into())),
            Ok(("Re[2Jlay Lab West".into(), "deepseek".into())),
        ]
    );
}

#[test]
fn import_preserves_internal_spaces_in_plain_display_names() {
    let link = "magpie://import?name=%E2%80%83Relay++Lab%C2%A0&chat=https://relay.invalid/v1";
    assert_eq!(
        empty().parse_import(link).map(|p| p.name),
        Ok("Relay  Lab".into())
    );
}

#[test]
fn import_truncates_the_normalized_name_at_a_utf8_boundary() {
    let set = empty();
    let prefixes = ["x".repeat(76), "x".repeat(77)];
    let names = prefixes.each_ref().map(|prefix| {
        let link = format!("magpie://import?preset=deepseek&name=%1B%07{prefix}界界");
        set.parse_import(&link).map(|p| p.name)
    });
    assert_eq!(names, prefixes.map(|prefix| Ok(format!("{prefix}界"))));
}

const CONTROLS_ONLY_NAME: &str = "%1B%07%0D%09%0A%C2%85%7F";

#[test]
fn import_uses_the_preset_name_when_normalization_leaves_it_empty() {
    let set = empty();
    let base = "magpie://import?preset=deepseek";
    let expected = set.parse_import(base).expect("valid preset link").name;
    let link = format!("{base}&name={CONTROLS_ONLY_NAME}");
    assert_eq!(set.parse_import(&link).map(|p| p.name), Ok(expected));
}

#[test]
fn import_requires_a_name_without_a_preset_after_normalization() {
    use moepie_core::providers::ProviderError;
    let link = format!("magpie://import?chat=https://relay.invalid/v1&name={CONTROLS_ONLY_NAME}");
    assert_eq!(empty().parse_import(&link).err(), Some(ProviderError::Id));
}

#[test]
fn import_rejects_controls_in_fields_other_than_name() {
    let set = empty();
    let accepted: Vec<_> = [
        "key=%09synthetic-key",
        "models=alpha,beta%1B%5B2J",
        "id=al%7Fternate",
        "chat=https://re%0Alay.invalid/v1",
        "catalog=deep%0Dseek",
        "website=https://docs.inva%09lid",
        "extra=synthetic%C2%85value",
    ]
    .into_iter()
    .filter(|fields| {
        set.parse_import(&format!("magpie://import?preset=deepseek&{fields}"))
            .is_ok()
    })
    .collect();
    assert!(
        accepted.is_empty(),
        "accepted fields with controls: {accepted:?}"
    );
}

#[test]
fn provider_add_checks_name_collisions_after_normalization() {
    use moepie_core::providers::ProviderSettings;
    let mut prior = ProviderSettings::new("existing");
    prior.name = "Relay Lab".into();
    prior.endpoints.chat = Some("https://existing.invalid/v1".into());
    let mut set = empty();
    set.providers.push(prior);
    let mut draft = ProviderSettings::new("new-relay");
    draft.name = "Re\rla\u{85}y\n\t  Lab".into();
    draft.endpoints.chat = Some("https://new.invalid/v1".into());
    assert_eq!(
        set.prepare_add(&mut draft).map(|()| draft.name),
        Ok("Relay Lab 2".into())
    );
}
