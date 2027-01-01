use super::{Context, duration, invalid, limits, oidc, safe};
use crate::failure;
use moepie_core::{
    access::{self, AccountRef, Accounts, Edit, Issue, Key, KeyStore, NewKey},
    clock::{TimeZone, Timestamp},
};
use serde_json::json;
use std::io::{self, Read};

fn custom_key(value: String) -> io::Result<String> {
    if value != "-" {
        return Ok(value);
    }
    let mut input = String::new();
    io::stdin()
        .lock()
        .take(4097)
        .read_to_string(&mut input)
        .map_err(|_| invalid())?;
    if input.len() > 4096 || input.trim().is_empty() {
        return Err(failure(
            1,
            "Expected one key of at most 4096 bytes on stdin",
        ));
    }
    // NewKey::Custom trims the complete value and rejects embedded whitespace.
    Ok(input)
}

#[derive(clap::Subcommand)]
pub enum Action {
    List,
    /// Print the new secret once. Use --key - to supply a value on stdin.
    Add {
        name: String,
        #[arg(long)]
        key: Option<String>,
    },
    Rotate {
        id: String,
    },
    Remove {
        id: String,
    },
    Move {
        id: String,
        place: usize,
    },
    Models {
        id: String,
        models: Vec<String>,
    },
    Accounts {
        id: String,
        accounts: Vec<String>,
    },
    Quotas {
        id: String,
        state: Option<Switch>,
    },
    Issuer {
        id: String,
        state: Option<Switch>,
    },
    /// Manage rules for issuing short-lived keys to CI jobs.
    Oidc {
        #[command(subcommand)]
        command: Option<oidc::Action>,
    },
    /// Show limits, reset or remove a numbered limit, or set a window.
    Limit(limits::Arguments),
    /// Issue a short-lived key, optionally under an existing issuer.
    Issue(Grant),
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

#[derive(clap::Args)]
pub struct Grant {
    #[arg(long)]
    ttl: String,
    #[arg(long, default_value = "")]
    name: String,
    #[arg(long, value_delimiter = ',')]
    models: Vec<String>,
    #[arg(long, value_delimiter = ',')]
    accounts: Vec<String>,
    #[arg(long)]
    tokens: Option<i64>,
    #[arg(long)]
    cost: Option<f64>,
    #[arg(long)]
    from: Option<String>,
    #[arg(long)]
    json: bool,
}

fn accounts(ctx: &Context<'_>, values: &[String]) -> io::Result<Accounts> {
    if values.is_empty() {
        return Ok(Accounts::default());
    }
    let set = ctx.providers()?;
    let known = set
        .providers
        .iter()
        .flat_map(|p| {
            p.keys.iter().map(|k| AccountRef {
                provider: &p.id,
                id: &k.id,
                label: k.label.as_deref().unwrap_or_default(),
            })
        })
        .collect::<Vec<_>>();
    Accounts::resolve(values, &known).map_err(io::Error::other)
}

impl Grant {
    fn issue(self, ctx: &Context<'_>, store: &KeyStore) -> io::Result<String> {
        if self.tokens.is_some_and(|v| v <= 0)
            || self.cost.is_some_and(|v| !v.is_finite() || v <= 0.)
        {
            return Err(invalid());
        }
        let input = Issue {
            ttl: duration(&self.ttl)?,
            name: self.name,
            tokens: self.tokens.unwrap_or_default(),
            cost: self.cost.unwrap_or_default(),
            models: self.models,
            accounts: accounts(ctx, &self.accounts)?,
        };
        let by = self
            .from
            .map(|id| {
                let cred = store.copy(&id).map_err(io::Error::other)?;
                store
                    .check(cred.secret(), ctx.now)
                    .map_err(|_| failure(1, "Invalid issuer"))
            })
            .transpose()?;
        let cred = store
            .issue(by.as_ref(), input, ctx.now)
            .map_err(io::Error::other)?;
        if !self.json {
            return Ok(format!("{}\n", cred.secret()));
        }
        let k = &cred.key;
        let mut value = json!({"id":k.id,"name":k.name,"key":cred.secret(),"expires":k.expires.map(|t|t.to_string())});
        if !k.issuer.is_empty() {
            value["issuer"] = json!(k.issuer);
        }
        if !k.models.is_empty() {
            value["models"] = json!(k.models);
        }
        if !k.accounts.is_empty() {
            value["accounts"] = json!(k.accounts);
        }
        if let Some(limit) = k.limits.as_slice().first() {
            value["limit"] = limit.issued_json();
        }
        // serde_json already escapes C0. Preserve DEL and C1 in the parsed
        // value while keeping the bytes out of the terminal.
        use std::fmt::Write as _;
        let mut out = String::new();
        for c in format!("{value:#}\n").chars() {
            if ('\u{7f}'..='\u{9f}').contains(&c) {
                write!(out, "\\u{:04x}", u32::from(c)).expect("write to string");
            } else {
                out.push(c);
            }
        }
        Ok(out)
    }
}

fn scope(mut values: Vec<String>) -> io::Result<Vec<String>> {
    if values == ["all"] {
        values.clear();
    }
    if values.iter().any(|s| s.trim().is_empty()) {
        return Err(invalid());
    }
    Ok(values)
}

impl Action {
    fn id(&self) -> &str {
        match self {
            Self::Rotate { id }
            | Self::Remove { id }
            | Self::Move { id, .. }
            | Self::Models { id, .. }
            | Self::Accounts { id, .. }
            | Self::Quotas { id, .. }
            | Self::Issuer { id, .. } => id,
            Self::Limit(args) => &args.id,
            _ => "",
        }
    }
    fn edit(&self, ctx: &Context<'_>, key: &Key) -> io::Result<Option<Edit>> {
        Ok(match self {
            Self::Remove { .. } => Some(Edit::Remove),
            Self::Move { place, .. } => Some(Edit::Move(place.checked_sub(1).ok_or_else(invalid)?)),
            Self::Models { models, .. } if !models.is_empty() => {
                Some(Edit::Models(scope(models.clone())?))
            }
            Self::Accounts {
                accounts: values, ..
            } if !values.is_empty() => {
                Some(Edit::Accounts(accounts(ctx, &scope(values.clone())?)?))
            }
            Self::Quotas { state: Some(s), .. } => Some(Edit::Quotas(matches!(s, Switch::On))),
            Self::Issuer { state: Some(s), .. } => Some(Edit::Issues(matches!(s, Switch::On))),
            Self::Limit(args) => args.edit(key.limits.as_slice())?,
            _ => None,
        })
    }
    pub(super) fn run(self, ctx: &Context<'_>) -> io::Result<String> {
        let store = KeyStore::new(ctx.root.join("v2").join(access::FILE_NAME));
        match self {
            Self::Add { name, key } => {
                let raw = key.map(custom_key).transpose()?;
                let kind = raw.as_deref().map_or(NewKey::Generated, NewKey::Custom);
                let c = store.add(&name, kind).map_err(io::Error::other)?;
                return Ok(format!("{}\n", c.secret()));
            }
            Self::Oidc { command } => return command.unwrap_or(oidc::Action::List).run(ctx.root),
            Self::Issue(grant) => return grant.issue(ctx, &store),
            _ => (),
        }
        let list = store.list().map_err(io::Error::other)?;
        if matches!(self, Self::List) {
            return table(ctx, &list.keys);
        }
        let id = self.id();
        let find = |keys: Vec<Key>| {
            keys.into_iter()
                .find(|k| k.id == id)
                .ok_or_else(|| failure(1, "Key not found"))
        };
        let mut k = find(list.keys)?;
        if matches!(self, Self::Rotate { .. }) {
            let c = store.rotate(id, &list.revision).map_err(io::Error::other)?;
            return Ok(format!("{}\n", c.secret()));
        }
        if let Some(edit) = self.edit(ctx, &k)? {
            store
                .edit(id, &list.revision, edit, ctx.now)
                .map_err(io::Error::other)?;
            match self {
                Self::Remove { .. } => return Ok("Gateway key removed\n".into()),
                Self::Move { place, .. } => {
                    return Ok(format!("Gateway key moved to place {place}\n"));
                }
                _ => k = find(store.list().map_err(io::Error::other)?.keys)?,
            }
        }
        self.show(ctx, &k)
    }
    fn show(&self, ctx: &Context<'_>, k: &Key) -> io::Result<String> {
        let message = match self {
            Self::Limit(_) => return limits::report(ctx, k),
            Self::Quotas { .. } if k.quotas => {
                "told the quotas of the providers and accounts it may use".into()
            }
            Self::Quotas { .. } => {
                "told no quotas when held to a budget, models or accounts".into()
            }
            Self::Issuer { .. } if k.issues => {
                "may issue short-lived keys, each held to its own models, accounts, limits and life"
                    .into()
            }
            Self::Issuer { .. } => "issues no keys".into(),
            Self::Accounts { .. } if k.accounts.is_empty() => "every account".into(),
            Self::Accounts { .. } => format!("only {}", k.accounts.join(", ")),
            Self::Models { .. } if !k.models.is_empty() => format!("only {}", k.models.join(", ")),
            Self::Models { .. } if !k.accounts.is_empty() => format!(
                "only its accounts' providers' models, {}",
                access::held(k).join(", ")
            ),
            Self::Models { .. } => "every model".into(),
            _ => return Err(invalid()),
        };
        Ok(format!("{}: {}\n", safe(&k.name), safe(&message)))
    }
}

fn state(k: &Key, now: Timestamp) -> String {
    let mut state = match k.expires {
        _ if k.off => "disabled".into(),
        Some(t) if t <= now => "expired".into(),
        Some(t) => format!(
            "until {}",
            TimeZone::system().to_datetime(t).strftime("%m-%d %H:%M")
        ),
        None => "enabled".into(),
    };
    if !k.issuer.is_empty() {
        state.push_str(&format!(" (issued by {})", k.issuer));
    } else if k.issues {
        state.push_str(", issues keys");
    }
    if k.browser {
        state.push_str(", browser only");
    }
    state
}
fn table(ctx: &Context<'_>, keys: &[Key]) -> io::Result<String> {
    let mut out = String::from("ID\tNAME\tSTATE\tGATEWAY KEY\tLIMIT\tMODELS\tACCOUNTS\n");
    let join = |v: &[String]| {
        if v.is_empty() {
            "all".to_owned()
        } else {
            safe(&v.join(","))
        }
    };
    let db = limits::ledger(ctx, keys)?;
    for k in keys {
        let words = limits::summary(ctx, k, db.as_ref())?;
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{words}\t{}\t{}\n",
            k.id,
            safe(&k.name),
            state(k, ctx.now),
            k.masked,
            join(&access::held(k)),
            join(&k.accounts)
        ));
    }
    Ok(out)
}
