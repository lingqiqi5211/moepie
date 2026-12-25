use super::*;

#[test]
fn an_edit_finished_before_the_lock_is_read_again() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(FILE_NAME);
    KeyStore::create(&path).unwrap();
    // The first read saw half of this file.
    let (doc, _) = preserve(&path, Error::Invalid("file")).unwrap();
    assert!(doc.keys.is_empty());
    assert!(!home.path().join("gateway-keys.json.bad-1").exists());
}
