use super::{Error, Moves, Raw, Result, Row, credentials, hex_hash, locate, provider, read, text};
use serde_json::{Value, json, value::to_raw_value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

fn kiro_key(key: &str) -> Result<Row> {
    let raw = json!({"agent":"kiro", "user":"Kiro API key", "first":true, "on":true,
        "auth":{"key":key}});
    Row::parse(&to_raw_value(&raw).map_err(|_| Error::Storage)?).ok_or(Error::Storage)
}

fn keep_primary(rows: &mut [Row]) -> Result<()> {
    let mut first_visible = BTreeMap::new();
    let mut explicit = BTreeMap::new();
    for (i, row) in rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.has("hidden"))
    {
        first_visible.entry(row.agent).or_insert(i);
        if row.flag("first") {
            explicit.insert(row.agent, i);
        }
    }
    for (agent, index) in first_visible {
        let selected = explicit.get(agent).copied();
        let row = &mut rows[selected.unwrap_or(index)];
        // The legacy gateway used the explicit primary even when on was
        // omitted. Without a primary, preserve explicit stops and timers.
        if !row.flag("paused") && (selected.is_some() || (!row.has("on") && !row.has("offUntil"))) {
            row.set_flag("first", true)?;
            row.set_flag("on", true)?;
            row.raw.remove("offUntil");
        }
    }
    Ok(())
}

fn add_kiro(source: &Path, rows: &mut Vec<Row>, notes: &mut Vec<String>) -> Result<()> {
    if locate::exists(&source.join("kiro-auth-token.json"))? {
        notes.push("Retired kiro skipped. The standalone kiro-auth-token.json does not identify the account. Sign in to the community plugin.".into());
    }
    match provider::retired_kiro_key(source, notes) {
        Ok(Some(key)) => {
            for row in rows.iter_mut().filter(|row| row.agent == "kiro") {
                row.set_flag("first", false)?;
                row.set_flag("on", false)?;
                row.raw.remove("offUntil");
            }
            rows.insert(0, kiro_key(&key)?);
        }
        Ok(None) => {}
        Err(Error::Config("providers.json")) => {
            notes.push(
                "Retired kiro skipped. Restore a readable providers.json and rerun import-legacy."
                    .into(),
            );
            rows.retain(|row| row.agent != "kiro");
        }
        Err(err) => return Err(err),
    }
    Ok(())
}

fn add_qoder(
    source: &Path,
    live: &Path,
    rows: &mut Vec<Row>,
    notes: &mut Vec<String>,
) -> Result<()> {
    const FILE: &str = "qoder.json";
    if !locate::exists(&source.join(FILE))? {
        return Ok(());
    }
    let skipped = "Retired qoder: 1 skipped. qoder.json does not identify a usable global Qoder account. Restore its saved sign-in or sign in to the community plugin for the correct site.";
    let mut auth: Value = match read(source, FILE) {
        Ok(auth) => auth,
        Err(Error::Config(FILE)) => {
            notes.push(skipped.into());
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    let uid = text(&auth["uid"]);
    let site = &auth["site"];
    if uid.is_empty()
        || text(&auth["token"]).is_empty()
        || !(site.is_null() || matches!(site.as_str(), Some("" | "qoder")))
    {
        notes.push(skipped.into());
        return Ok(());
    }
    // The old single-account importer preferred a newer login with this UID.
    if rows.iter().any(|row| {
        row.agent == "qoder" && row.auth["uid"] == uid && !text(&row.auth["token"]).is_empty()
    }) {
        return Ok(());
    }
    let email = text(&auth["email"]);
    let user = if email.is_empty() { uid } else { email }.to_owned();
    if text(&auth["machine_id"]).is_empty() {
        let identity = hex_hash(&format!(
            "magpie qoder legacy machine\n{}\n{uid}",
            live.display()
        ));
        auth["machine_id"] = json!(credentials::device_id(&identity));
    }
    let raw = json!({"agent":"qoder", "user":user, "on":true, "auth":auth});
    rows.push(Row::parse(&to_raw_value(&raw).map_err(|_| Error::Storage)?).ok_or(Error::Storage)?);
    Ok(())
}

pub(super) fn read_rows(
    source: &Path,
    live: &Path,
    logins: &[Raw],
    moved: &Moves,
    notes: &mut Vec<String>,
) -> Result<Vec<Row>> {
    let mut rows: Vec<_> = logins.iter().filter_map(|raw| Row::parse(raw)).collect();
    // A completed move or removal must never resurrect backed-up credentials.
    for (id, entry) in moved {
        if matches!(entry.state.as_str(), "moving" | "back" | "failed") {
            rows.extend(
                entry
                    .backup
                    .iter()
                    .flatten()
                    .filter_map(|raw| Row::parse(raw).filter(|row| row.agent == id.as_str())),
            );
        }
    }
    add_kiro(source, &mut rows, notes)?;
    add_qoder(source, live, &mut rows, notes)?;
    let mut seen = BTreeSet::new();
    rows.retain(|row| seen.insert(row.key()));
    keep_primary(&mut rows)?;
    Ok(rows)
}
