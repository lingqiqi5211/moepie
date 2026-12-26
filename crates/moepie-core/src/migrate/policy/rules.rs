//! Caller IDs are independent of provider key IDs. Keep the old parent IDs
//! so existing caller usage, issued children and rules refer to the same key.
use super::*;
use access::oidc;

pub(super) fn convert(source: &Path, records: &[access::Record], out: &mut Output) -> Result<()> {
    // A missing file defaults to an empty list. An explicit null is corrupt.
    let rows: Vec<Box<RawValue>> = provider::read(source, oidc::FILE_NAME, &mut out.notes)?;
    let keys: Vec<_> = records.iter().map(|r| r.key.clone()).collect();
    let raw = engine::json(&rows)?;
    let checked = oidc::validate_and_encode(&raw, &keys).map_err(|_| Error::Config)?;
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
    let encoded =
        oidc::validate_and_encode(&engine::json(&valid)?, &keys).map_err(|_| Error::Config)?;
    out.notes
        .push(format!("OIDC rules: {} valid.", valid.len()));
    out.files.insert(oidc::FILE_NAME.into(), encoded.bytes);
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<()> {
    let listing = oidc::read_raw(root).map_err(|_| Error::Verify)?;
    if listing.entries.iter().any(|entry| entry.problem.is_some()) {
        return Err(Error::Verify);
    }
    Ok(())
}
