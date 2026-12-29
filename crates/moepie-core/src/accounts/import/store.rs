use super::{Candidate, Issue, Outcome, Planned, Provider, ResultRow, parse::text};
use crate::{
    accounts::{Error, Library, Replacement, SavedLogin, claude, codex, records::source_rows},
    clock::Timestamp,
    logins::Workspace,
    providers::ProviderSettings,
};
use serde_json::{Value, json, value::to_raw_value};
use std::collections::BTreeMap;

pub(super) fn commit(
    library: &Library,
    provider: Provider,
    plan: &[Planned],
    now: Timestamp,
    settings: &mut ProviderSettings,
) -> Result<Vec<ResultRow>, Error> {
    library.import_edit(provider.id(), now, |source, records| {
        let mut changed = false;
        let mut aliases = Vec::new();
        let mut results = Vec::with_capacity(plan.len());
        for planned in plan {
            let outcome = match &planned.candidate {
                Err(issue) => Outcome::Refused(*issue),
                Ok(candidate) => {
                    let rows = source_rows(records, source)?;
                    match prepare(provider, candidate, &rows) {
                        Ok(Decision::Exists(key)) => Outcome::Exists(key),
                        Ok(Decision::Write { patch, previous }) => {
                            let record = to_raw_value(&patch).map_err(|_| Error::InvalidData)?;
                            let replacement = Replacement {
                                previous,
                                record: &record,
                                state: None,
                            };
                            match records.replace(source, &[replacement]) {
                                Ok(mut keys) => {
                                    let key = keys.pop().ok_or(Error::Write)?;
                                    changed = true;
                                    if !candidate.alias.is_empty() {
                                        aliases.push((
                                            text(&patch, &["user"]).to_owned(),
                                            candidate.alias.as_str(),
                                        ));
                                    }
                                    if previous.is_some() {
                                        Outcome::Updated(key)
                                    } else {
                                        Outcome::Added(key)
                                    }
                                }
                                Err(Error::Conflict) => Outcome::Refused(Issue::IdentityConflict),
                                Err(error) => return Err(error),
                            }
                        }
                        Err(issue) => Outcome::Refused(issue),
                    }
                }
            };
            results.push(planned.result(outcome));
        }
        if !aliases.is_empty() {
            let rows = source_rows(records, source)?;
            apply_aliases(settings, &rows, &aliases)?;
        }
        Ok((results, changed))
    })
}

fn apply_aliases(
    settings: &mut ProviderSettings,
    rows: &[SavedLogin],
    aliases: &[(String, &str)],
) -> Result<(), Error> {
    let mut names = match settings.accounts.get("accountNames") {
        Some(raw) => {
            match serde_json::from_str::<Option<BTreeMap<String, Option<String>>>>(raw.get()) {
                Ok(names) => names.unwrap_or_default(),
                Err(_) => return Ok(()),
            }
        }
        None => BTreeMap::new(),
    };
    let normalized = |name: &str| {
        name.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let mut changed = false;
    for (user, alias) in aliases {
        let label = alias.split_whitespace().collect::<Vec<_>>().join(" ");
        if label.is_empty() || label.chars().count() > 64 {
            continue;
        }
        let user = normalized(user);
        let compare = normalized(&label);
        if names.iter().any(|(key, name)| {
            name.as_ref().is_some_and(|name| {
                !name.trim().is_empty() && (normalized(key) == user || normalized(name) == compare)
            })
        }) || rows.iter().any(|row| {
            let other = normalized(&row.login.user);
            other != user
                && (other == compare || other.split(" · ").next() == Some(compare.as_str()))
        }) {
            continue;
        }
        names.retain(|key, _| normalized(key) != user);
        names.insert(user, Some(label));
        changed = true;
    }
    if changed {
        settings.accounts.insert(
            "accountNames".into(),
            to_raw_value(&names).map_err(|_| Error::InvalidData)?,
        );
    }
    Ok(())
}

enum Decision<'a> {
    Exists(crate::accounts::AccountKey),
    Write {
        patch: Value,
        previous: Option<&'a SavedLogin>,
    },
}

fn prepare<'a>(
    provider: Provider,
    candidate: &Candidate,
    rows: &'a [SavedLogin],
) -> Result<Decision<'a>, Issue> {
    let seat = match provider {
        Provider::Codex => codex::saved_seat,
        Provider::Claude => claude::seat,
    };
    let mut workspaces = Vec::with_capacity(rows.len());
    let mut previous = None;
    for row in rows {
        let saved_seat = seat(row).map_err(|_| Issue::IdentityConflict)?;
        let raw: Value =
            serde_json::from_str(row.record.get()).map_err(|_| Issue::IdentityConflict)?;
        let equal = same_credential(provider, &candidate.patch, &raw);
        if saved_seat == candidate.seat
            || equal && same_legacy_claude_seat(provider, &candidate.patch, &raw)
        {
            if previous.replace((row, raw, equal)).is_some() {
                return Err(Issue::IdentityConflict);
            }
        } else if equal || ambiguous_claude_seat(provider, &candidate.patch, &raw) {
            return Err(Issue::IdentityConflict);
        }
        workspaces.push(Workspace {
            seat: saved_seat,
            user: &row.login.user,
            hidden: row.hidden,
        });
    }
    if let Some((row, raw, equal)) = previous {
        return replace(provider, candidate, row, raw, equal);
    }
    let naming = match provider {
        Provider::Codex => codex::naming,
        Provider::Claude => claude::naming,
    };
    let base = text(&candidate.patch, &["user"]);
    let user = naming(&workspaces, &candidate.seat, base).map_err(|_| Issue::IdentityConflict)?;
    let mut patch = candidate.patch.clone();
    patch["user"] = json!(user);
    Ok(Decision::Write {
        patch,
        previous: None,
    })
}

fn replace<'a>(
    provider: Provider,
    candidate: &Candidate,
    previous: &'a SavedLogin,
    raw: Value,
    equal: bool,
) -> Result<Decision<'a>, Issue> {
    if previous.hidden {
        return Err(Issue::SavedSignIn);
    }
    if equal {
        return Ok(Decision::Exists(previous.login.key.clone()));
    }
    if raw["held"] == true || !text(&raw, &["home"]).is_empty() {
        return Err(Issue::SavedSignIn);
    }
    let mut patch = candidate.patch.clone();
    match provider {
        Provider::Codex => {
            if raw["accessOnly"] != true
                || !newer_codex(&patch, &raw, previous.login.lapsed.is_some())
            {
                return Err(Issue::SavedSignIn);
            }
            // Legacy fixes may expose a stable ID that predates this import.
            patch
                .as_object_mut()
                .ok_or(Issue::InvalidEntry)?
                .remove("id");
        }
        Provider::Claude => {
            let expiry = |value: &Value| {
                value["auth"]["claudeAiOauth"]["expiresAt"]
                    .as_i64()
                    .unwrap_or(0)
            };
            if expiry(&patch) <= 1 || expiry(&patch) <= expiry(&raw) {
                return Err(Issue::SavedSignIn);
            }
            merge_claude(&mut patch, raw);
        }
    }
    patch["user"] = json!(previous.login.user);
    patch["lapsed"] = json!("");
    patch["refused"] = json!("");
    Ok(Decision::Write {
        patch,
        previous: Some(previous),
    })
}

fn newer_codex(candidate: &Value, saved: &Value, lapsed: bool) -> bool {
    let expiration = |row: &Value| {
        serde_json::to_vec(&row["auth"])
            .ok()
            .and_then(|bytes| codex::Auth::parse(&bytes).ok())
            .and_then(|auth| auth.expires)
    };
    lapsed
        || expiration(candidate).is_some_and(|next| expiration(saved).is_none_or(|old| next > old))
}

fn merge_claude(patch: &mut Value, mut previous: Value) {
    if let (Some(next), Some(saved)) = (
        patch["auth"].as_object_mut(),
        previous["auth"].as_object_mut(),
    ) {
        for (key, value) in std::mem::take(saved) {
            if key != "claudeAiOauth" {
                next.entry(key).or_insert(value);
            }
        }
    }
    for (container, slot) in [("auth", "claudeAiOauth"), ("profile", "")] {
        let (next, old) = if slot.is_empty() {
            (&mut patch[container], &mut previous[container])
        } else {
            (&mut patch[container][slot], &mut previous[container][slot])
        };
        if let (Some(new), Some(saved)) = (next.as_object_mut(), old.as_object_mut()) {
            for (name, value) in std::mem::take(saved) {
                if !new.contains_key(&name) || new[&name] == "" {
                    new.insert(name, value);
                }
            }
        }
    }
    if patch["plan"] == "" && previous["plan"].is_string() {
        patch["plan"] = previous["plan"].take();
    }
}

fn same_credential(provider: Provider, first: &Value, other: &Value) -> bool {
    let (slot, fields) = match provider {
        Provider::Codex => ("tokens", ["access_token", ""]),
        Provider::Claude => ("claudeAiOauth", ["accessToken", "refreshToken"]),
    };
    fields.iter().filter(|name| !name.is_empty()).any(|name| {
        let a = text(&first["auth"][slot], &[*name]);
        !a.is_empty() && a == text(&other["auth"][slot], &[*name])
    })
}

fn same_legacy_claude_seat(provider: Provider, first: &Value, other: &Value) -> bool {
    ambiguous_claude_seat(provider, first, other)
        && text(&first["profile"], &["organizationUuid"])
            .eq_ignore_ascii_case(text(&other["profile"], &["organizationUuid"]))
}

fn ambiguous_claude_seat(provider: Provider, first: &Value, other: &Value) -> bool {
    let a = &first["profile"];
    let b = &other["profile"];
    provider == Provider::Claude
        && text(a, &["emailAddress"]).eq_ignore_ascii_case(text(b, &["emailAddress"]))
        && [a, b].iter().any(|p| text(p, &["accountUuid"]).is_empty())
}
