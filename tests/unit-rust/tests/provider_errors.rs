use std::{fs, sync::Arc};

use moepie_core::providers::{
    ProviderError as Error, ProviderFile, ProviderSet, ProviderSettings, ProviderStore,
};
use moepie_unit_tests::TestSandbox;

#[test]
fn newer_versions_block_every_write_without_backup_or_publication() {
    let home = TestSandbox::new();
    let path = home.path("providers.json");
    let file = ProviderFile::create(&path).unwrap();
    let mut p = ProviderSettings::new("one");
    p.endpoints.chat = Some("https://example.invalid/v1".into());
    let good = file.insert(p).unwrap();
    let revision = good.providers[0].revision();
    let backup = fs::read(home.path("providers.json.bak")).unwrap();
    let original = fs::read(&path).unwrap();
    for future in [
        r#"{"version":2,"providers":[]}"#,
        r#"{"newField":true,"providers":{"secret":"example-new"},"version":3}"#,
        "\u{feff}{\"version\":4294967296,\"records\":[]}",
    ] {
        fs::write(&path, future).unwrap();
        let previous = fs::metadata(&path).unwrap().modified().unwrap();
        for error in [
            ProviderSet::parse(future.as_bytes()).err(),
            ProviderFile::create(&path).err(),
            ProviderFile::open(&path).err(),
            file.reload().err(),
            file.insert(ProviderSettings::new("other")).err(),
            file.update("one", &revision, |_| panic!("edit must not run"))
                .err(),
            file.delete("one", &revision).err(),
        ] {
            let error = error.unwrap();
            assert_eq!(error, Error::NewerVersion);
            assert!(error.to_string().contains("written by a newer version"));
            assert!(!format!("{error:?} {error}").contains("example-new"));
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), future);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), previous);
        assert_eq!(fs::read(home.path("providers.json.bak")).unwrap(), backup);
        assert!(!home.path("providers.json.bad-1").exists());
        assert!(Arc::ptr_eq(&good, &file.snapshot()));
    }
    fs::write(&path, original).unwrap();
    assert_eq!(file.reload().unwrap().providers[0].revision(), revision);
}
