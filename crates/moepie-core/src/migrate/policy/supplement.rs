//! The first migration release wrote a receipt without policy hashes. Complete
//! only that format. Deleting a key file after this point must never revive it.
use super::*;
use engine::{RECEIPT, Receipt, load};

pub(super) fn complete(job: &Migration<'_>, root: &Path, check: bool) -> Result<Option<String>> {
    let path = root.join(RECEIPT);
    let mut receipt: Receipt = load(&path)?;
    if !receipt.policy.is_empty() {
        return Ok(None);
    }
    let _lock = if check {
        None
    } else {
        Some(engine::lock(root)?)
    };
    let _gate = if check { None } else { Some(job.enter(root)?) };
    if !check {
        receipt = load(&path)?;
        if !receipt.policy.is_empty() {
            return Ok(None);
        }
    }
    let (original, _) = rollback::original(root, &receipt)?;
    let v2 = root.join("v2");
    let mut out = installed(&original, &v2)?;
    let mut report =
        String::from("Complete earlier upgrade. Existing settings and keys are kept.\n");
    report.push_str(&out.notes.join("\n"));
    report.push('\n');
    if check {
        return Ok(Some(report));
    }
    let p = job.progress;
    p.stage(Stage::Install);
    // Every publication is atomic and made while holding both startup locks.
    // On restart skip the complete files and retry only missing ones. The
    // receipt commits the set last, after re-opening every live store.
    out.files
        .insert("migration-policy.txt".into(), report.as_bytes().to_vec());
    for (name, bytes) in out.files {
        let dest = v2.join(name);
        let parent = dest.parent().ok_or(Error::Environment)?;
        validate(parent)?;
        if !exists(parent)? {
            tree::directory(parent, p)?;
        }
        if !exists(&dest)? {
            tree::atomic(&dest, &bytes, p)?;
        }
    }
    p.stage(Stage::Verify);
    Policy.verify(&v2)?;
    receipt.policy = hashes(&v2)?;
    tree::atomic(&path, &engine::json(&receipt)?, p)?;
    Ok(Some(report))
}
