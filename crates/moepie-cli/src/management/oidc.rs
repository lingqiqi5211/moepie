//! OIDC rule commands. Only the shared store validates policies and writes files.
use super::{duration, invalid, safe};
use crate::failure;
use moepie_core::access::oidc::{self, Error, Listing, Rule};
use std::{io, path::Path};

#[derive(clap::Subcommand)]
pub enum Action {
    List,
    Add {
        // Preserve ordering between shorthand flags and repeated --claim values.
        #[arg(required=true,allow_hyphen_values=true,num_args=1..)]
        fields: Vec<String>,
    },
    Remove {
        id: String,
    },
}

fn arguments(fields: &[String]) -> io::Result<Rule> {
    let mut rule = Rule::default();
    for pair in fields.chunks(2) {
        let [flag, value] = pair else {
            return Err(invalid());
        };
        if value.starts_with("--") {
            return Err(invalid());
        }
        let (name, pattern) = match flag.as_str() {
            "--repo" => ("repository", value.as_str()),
            "--owner" => ("repository_owner", value.as_str()),
            "--ref" => ("ref", value.as_str()),
            "--environment" => ("environment", value.as_str()),
            "--claim" => value.split_once('=').ok_or_else(invalid)?,
            "--key" => {
                rule.key.clone_from(value);
                continue;
            }
            "--issuer" => {
                rule.issuer.clone_from(value);
                continue;
            }
            "--audience" => {
                rule.audience.clone_from(value);
                continue;
            }
            "--ttl" => {
                rule.ttl = duration(value)?
                    .as_secs()
                    .try_into()
                    .map_err(|_| invalid())?;
                // Zero means default to the store, but an explicit zero is invalid.
                if rule.ttl == 0 {
                    return Err(io::Error::other(Error::Lifetime));
                }
                continue;
            }
            _ => return Err(invalid()),
        };
        rule.claims.insert(name.into(), pattern.into());
    }
    if rule.key.is_empty() {
        return Err(invalid());
    }
    Ok(rule)
}

fn lifetime(seconds: i64) -> String {
    let minutes = seconds / 60;
    match minutes {
        0 => format!("{seconds}s"),
        1..60 => format!("{minutes}m{}s", seconds % 60),
        _ => format!("{}h{}m{}s", minutes / 60, minutes % 60, seconds % 60),
    }
}

fn add(root: &Path, fields: &[String]) -> io::Result<String> {
    let rule = arguments(fields)?;
    let saved = oidc::add(root, rule).map_err(|e| match e {
        Error::Parent => failure(1, "Parent key missing or unable to issue keys. Check gateway-key list and gateway-key issuer <id> on."),
        _ => io::Error::other(e),
    })?;
    Ok(format!(
        "OIDC rule {}: a token from {} with audience {} and {} claim(s) matched gets a key issued under {}, living up to {}.\nPOST it to /v1/magpie/keys/oidc as Authorization: Bearer <token>.\n",
        safe(&saved.id),
        safe(&saved.issuer),
        safe(&saved.audience),
        saved.claims.len(),
        safe(&saved.key),
        lifetime(saved.ttl)
    ))
}

// An invalid entry may have no ID or share its ID with another row. Bind its
// displayed removal handle to the exact revision so it can never move silently.
fn handle(list: &Listing, index: usize) -> String {
    format!("@{}-{}", index + 1, list.revision)
}
fn table(list: &Listing) -> String {
    if list.entries.is_empty() {
        return "No OIDC rules: moepie gateway-key oidc add --key <id> --repo owner/name\n".into();
    }
    let mut text = String::from("ID\tKEY\tTTL\tAUDIENCE\tCLAIMS\tISSUER\n");
    for (index, entry) in list.entries.iter().enumerate() {
        match (&entry.rule, &entry.problem) {
            (Some(r), None) => {
                let claims = r
                    .claims
                    .iter()
                    .map(|(name, value)| format!("{name}={value}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\n",
                    safe(&r.id),
                    safe(&r.key),
                    lifetime(r.ttl),
                    safe(&r.audience),
                    safe(&claims),
                    safe(&r.issuer)
                ));
            }
            (_, problem) => text.push_str(&format!(
                "{}\t-\t-\t-\t-\tproblem: {}\n",
                handle(list, index),
                problem.as_ref().unwrap_or(&Error::Fields)
            )),
        }
    }
    text
}
fn remove(root: &Path, id: &str) -> io::Result<String> {
    let list = oidc::read_raw(root).map_err(io::Error::other)?;
    let mut matches = list.entries.iter().enumerate().filter(|(i, e)| {
        e.rule
            .as_ref()
            .is_some_and(|r| !id.is_empty() && r.id == id)
            || e.problem.is_some() && handle(&list, *i) == id
    });
    let (index, _) = matches
        .next()
        .ok_or_else(|| io::Error::other(Error::NotFound))?;
    if matches.next().is_some() {
        return Err(failure(
            1,
            "Duplicate rule ID. Use the identifier shown by gateway-key oidc list.",
        ));
    }
    match oidc::remove(root, &list.revision, index) {
        Ok(()) => Ok("OIDC rule removed\n".into()),
        Err(Error::Conflict) => {
            oidc::read_raw(root).map_err(io::Error::other)?;
            Err(io::Error::other(Error::Conflict))
        }
        Err(e) => Err(io::Error::other(e)),
    }
}
impl Action {
    pub(super) fn run(self, root: &Path) -> io::Result<String> {
        match self {
            Self::List => oidc::read_raw(root)
                .map(|l| table(&l))
                .map_err(io::Error::other),
            Self::Add { fields } => add(root, &fields),
            Self::Remove { id } => remove(root, &id),
        }
    }
}
