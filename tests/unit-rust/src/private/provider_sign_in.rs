use super::*;

#[test]
fn external_provider_write_after_the_first_sign_in_save_is_not_overwritten() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("providers.json");
    let file = ProviderFile::create(&path).unwrap();
    let set = file.insert(crate::accounts::copilot::provider()).unwrap();
    let revision = set.get("copilot").unwrap().revision();
    let mut external = Vec::new();
    let result = file.update_if_changed("copilot", &revision, None, |provider, _, persist| {
        provider.name = "First save".into();
        persist(provider)?;
        external = std::fs::read(&path).unwrap();
        external.extend_from_slice(b"\n ");
        fs_store::write_atomic(&path, &external, Access::Private).unwrap();
        provider.proxy = Some("direct".into());
        Ok(())
    });
    assert!(matches!(result, Err(ProviderError::Conflict)));
    assert!(!external.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), external);
}
