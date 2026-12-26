//! Caller IDs are independent of provider key IDs. Keep the old parent IDs
//! so existing caller usage, issued children and rules refer to the same key.
use super::*;
use access::oidc;

// Check only the parent relationship here. Runtime still checks the real
// off flag when compiling active exchange policies. Never write this copy.
fn validate(raw: &[u8], mut parents: Vec<access::Key>) -> Result<oidc::Migration> {
    for key in &mut parents {
        key.off = false;
    }
    oidc::validate_and_encode(raw, &parents).map_err(|_| Error::Config("oidc-rules.json"))
}

pub(super) fn convert(source: &Path, records: &[access::Record], out: &mut Output) -> Result<()> {
    // A missing file defaults to an empty list. An explicit null is corrupt.
    let rows: Vec<Box<RawValue>> = provider::read(source, oidc::FILE_NAME, &mut out.notes)?;
    let keys: Vec<_> = records.iter().map(|r| r.key.clone()).collect();
    let raw = engine::json(&rows)?;
    let checked = validate(&raw, keys.clone())?;
    let mut valid = Vec::new();
    for (index, entry) in checked.entries.into_iter().enumerate() {
        if entry.problem.is_some() {
            out.isolate(
                "oidc",
                index,
                &entry.raw,
                "invalid rule or unavailable parent",
            );
        } else {
            valid.push(entry.raw);
        }
    }
    let encoded = validate(&engine::json(&valid)?, keys)?;
    out.notes
        .push(format!("OIDC rules: {} valid.", valid.len()));
    out.files.insert(oidc::FILE_NAME.into(), encoded.bytes);
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<()> {
    let keys = KeyStore::new(root.join("v2").join(access::FILE_NAME))
        .list()
        .map_err(|_| Error::Verify)?
        .keys;
    let listing = validate(&fs::read(oidc::path(root))?, keys).map_err(|_| Error::Verify)?;
    if listing.entries.iter().any(|entry| entry.problem.is_some()) {
        return Err(Error::Verify);
    }
    Ok(())
}
