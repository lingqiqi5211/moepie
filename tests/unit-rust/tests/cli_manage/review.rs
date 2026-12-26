use super::*;
use moepie_core::catalog::Discovery;

#[test]
fn preset_switch_moves_docs_catalog_and_key_page_together() {
    let s = fixture();
    let mut p = ProviderSettings::from_preset("tencent-cloud", Some("plan")).unwrap();
    p.add_key("synthetic-plan", None).unwrap();
    providers(&s).insert(p).unwrap();
    for region in ["cn", "intl", "plan"] {
        invoke(&s, &format!("provider set tencent-cloud region={region}"));
        let expected = ProviderSettings::from_preset("tencent-cloud", Some(region)).unwrap();
        let actual = providers(&s).snapshot();
        let p = &actual.providers[0];
        assert_eq!(
            Discovery::read(p).unwrap().catalog,
            Discovery::read(&expected).unwrap().catalog
        );
        for key in ["website", "keysUrl"] {
            assert_eq!(p.display[key].get(), expected.display[key].get());
        }
    }
    invoke(&s, "provider set tencent-cloud catalog=my-catalog plan=cn");
    let stored = providers(&s).snapshot();
    assert_eq!(
        Discovery::read(&stored.providers[0]).unwrap().catalog,
        "my-catalog"
    );
}
