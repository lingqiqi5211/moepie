use moepie_core::providers::{ProviderSettings, address_of, presets};

#[test]
fn local_origins_move_every_protocol_and_leave_presets_alone() {
    assert_eq!(
        address_of(["plugin://custom", "http://box.invalid/v1"]).as_deref(),
        Some("http://box.invalid")
    );
    for id in ["ollama", "lmstudio", "omlx", "mlx-serve", "llamacpp"] {
        let pr = presets().get(id).unwrap();
        let original = pr.chat.clone();
        let mut p = pr.at_address(" box.invalid:8081/v1 ").unwrap();
        let ep = &p.endpoints;
        assert_eq!(ep.chat.as_deref(), Some("http://box.invalid:8081/v1"));
        assert_eq!(
            ep.responses,
            pr.responses.as_ref().map(|_| ep.chat.clone().unwrap())
        );
        assert_eq!(
            ep.anthropic,
            pr.anthropic
                .as_ref()
                .map(|_| "http://box.invalid:8081".to_owned())
        );
        assert_eq!(
            p.decide,
            pr.decide.as_ref().map(|_| ep.chat.clone().unwrap())
        );
        p.endpoints.gemini = Some("http://old.invalid/custom/v1beta".into());
        p.at_address("HTTPS://[::1]:8443/path/?x=1#fragment")
            .unwrap();
        assert_eq!(
            p.endpoints.gemini.as_deref(),
            Some("https://[::1]:8443/custom/v1beta")
        );
        assert_eq!(
            p.decision_base(),
            pr.decide.as_ref().map(|_| "https://[::1]:8443/v1")
        );
        assert_eq!(pr.chat, original);
    }
    assert_eq!(
        address_of(["bad", "", "https://[::1]:1234/a", "http://second.invalid"]).as_deref(),
        Some("https://[::1]:1234")
    );
    assert!(address_of(["", "not a url"]).is_none());
}

#[test]
fn refused_moves_are_atomic_even_when_the_last_base_is_bad() {
    let mut p = ProviderSettings::from_preset("omlx", None).unwrap();
    let old = p.revision();
    p.at_address("  ").unwrap();
    for bad in [
        "http://",
        "ftp://host.invalid",
        ":91",
        "two words",
        "box:abc",
        "box:70000",
        "box:0",
    ] {
        assert!(p.at_address(bad).is_err());
        assert_eq!(p.revision(), old);
    }
    p.decide = Some("http://[broken".into());
    let old = p.revision();
    assert!(p.at_address("new.invalid").is_err());
    assert_eq!(old, p.revision());
}
