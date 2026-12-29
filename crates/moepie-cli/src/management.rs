//! Management runs synchronously. Only explicit network actions start Tokio.
use crate::{failure, output, paths};
use moepie_core::{
    clock::{SystemClock, Timestamp},
    fs_store,
    providers::ProviderSet,
};
use std::{
    fmt,
    io::{self, BufRead, Read},
    path::Path,
    sync::Arc,
    time::Duration,
};

mod account_import;
#[doc(hidden)]
pub mod accounts;
mod controls;
mod fields;
mod google_project;
mod groups;
mod import;
mod keys;
mod limits;
mod models;
mod network;
mod oidc;
mod pool;
mod providers;
mod usage;

#[derive(clap::Subcommand)]
pub enum Commands {
    /// Show configured providers without revealing their secrets.
    Providers,
    /// List built-in provider presets.
    Presets,
    /// Show a provider by ID, add or set fields, change key, models, fallback or test.
    #[command(
        after_help = "provider add NAME [KEY] [FIELD=VALUE ...]\nprovider set ID FIELD=VALUE ...\nprovider key ID KEY (use - for stdin)\nprovider models ID [all|best|none|MODEL ...|+MODEL -MODEL ...]\nprovider test ID [--as codex|claude-code] [MODEL ...]\nprovider fallback ID [none|TARGET ...]\nOther actions: rm, icon, on, off, listed, refresh, fetch, refresh-every, auto-include, account-models, account-concurrency, pool, account-cap, account-weight, budget, queue, rpm, first-token, at-once, accounts-at-once, quota-rest, rest-cap"
    )]
    Provider {
        #[arg(required=true,allow_hyphen_values=true,num_args=1..)]
        args: Vec<String>,
    },
    /// Preview a local import link and ask before replacing any existing provider.
    Import {
        link: String,
        #[arg(short = 'y', long)]
        yes: bool,
    },
    /// List exposed models and routing groups.
    Models { agent: Option<String> },
    /// Inspect or edit model names, capabilities and prices.
    #[command(
        after_help = "model name|efforts|context|output|wire|id PROVIDER/MODEL [VALUE | --reset]\nmodel spec PROVIDER/MODEL [--context N] [--output N] [--vision on|off|auto] [--reasoning LEVELS]\nmodel price PROVIDER/MODEL [IN,OUT,READ,WRITE[,HOUR] [--tier SIZE RATES] ...]\nmodel alias MODEL [NAME | --reset]\nmodel names|prices|wires|ids|aliases|specs|disabled\nmodel enable|disable PATTERN ...\nmodel suffix [on|own|off|id|first]\nmodel compact [on|off|SIZE]"
    )]
    Model {
        #[arg(required=true,allow_hyphen_values=true,num_args=1..)]
        args: Vec<String>,
    },
    /// Show saved Agent model restrictions.
    Visible {
        #[arg(allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Refresh public model metadata and ready providers' model lists.
    Sync,
    /// List routing groups and their members.
    Groups,
    /// Show, add, edit, copy or remove a group and manage routing rules.
    #[command(
        after_help = "group [show] ID\ngroup add NAME models=PROVIDER/MODEL,...\ngroup set ID FIELD=VALUE ...\ngroup pick ID MODEL\ngroup rule [add|rm|move|classifier] GROUP ...\ngroup copy|rm|restore|auto|template ..."
    )]
    Group {
        #[arg(required=true,allow_hyphen_values=true,num_args=1..)]
        args: Vec<String>,
    },
    /// Summarize calls or export one CSV row per request.
    Usage(usage::Arguments),
    /// Sessions are not available in this release.
    Sessions {
        #[arg(allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Sign in to a subscription or import selected account exports.
    #[command(
        alias = "accounts",
        after_help = "accounts add <agent>\naccounts import <codex|claude> <file>... [--yes]\nCodex imports use access tokens only."
    )]
    Account {
        #[arg(allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Subscription quotas are not available in this release.
    #[command(alias = "quotas", hide = true)]
    Quota {
        #[arg(allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Manage gateway credentials, scopes and spending limits.
    #[command(
        after_help = "gateway-key add NAME [--key VALUE | --key -]\ngateway-key issue --ttl DURATION [--name NAME] [--models CSV] [--accounts CSV] [--from ID] [--tokens N] [--cost USD] [--json]\ngateway-key issuer <id> [on|off]\ngateway-key oidc [list] | remove RULE_ID\ngateway-key oidc add --key ID [--repo OWNER/NAME] [--owner OWNER] [--ref REF] [--environment NAME] [--claim NAME=VALUE ...] [--issuer URL] [--audience AUD] [--ttl DURATION]\ngateway-key limit ID [list|off|reset [N]|remove N|[add] day|week|month|Nd|Nh [--tokens N] [--cost USD] [--cache-reads]]"
    )]
    GatewayKey {
        #[command(subcommand)]
        action: Option<keys::Action>,
    },
}

// Command arguments include credentials and private import links.
impl fmt::Debug for Commands {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Management(..)")
    }
}

impl Commands {
    pub fn run(self) -> io::Result<()> {
        let paths = paths()?;
        let root = paths.data_root()?;
        let now = Timestamp::now();
        if let Self::Account { args } = &self
            && args.first().is_some_and(|s| s == "add")
        {
            Context::open(&root, now)?;
            return output(accounts::production(&root, args, &paths.home)?);
        }
        if let Self::Usage(args) = self {
            use std::io::Write;
            let mut stdout = io::BufWriter::new(io::stdout().lock());
            args.write(&Context::open(&root, now)?, &mut stdout)?;
            return stdout.flush();
        }
        let mut ctx = Context::open(&root, now)?;
        ctx.home = Some(&paths.home);
        output(self.execute_in(&ctx, import::prompt)?)
    }

    /// Use an already selected root. Never search for an alternative directory.
    pub fn execute(self, root: &Path, now: Timestamp) -> io::Result<String> {
        self.execute_with_prompt(root, now, import::prompt)
    }

    /// Supply the response to the interactive import preview. The callback
    /// only runs after validation, and never for an explicit `--yes`.
    #[doc(hidden)]
    pub fn execute_with_prompt(
        self,
        root: &Path,
        now: Timestamp,
        prompt: impl FnOnce() -> io::Result<String>,
    ) -> io::Result<String> {
        self.execute_in(&Context::open(root, now)?, prompt)
    }

    fn execute_in(
        self,
        ctx: &Context<'_>,
        prompt: impl FnOnce() -> io::Result<String>,
    ) -> io::Result<String> {
        match self {
            Self::Usage(args) => {
                let mut buf = Vec::new();
                args.write(ctx, &mut buf)?;
                String::from_utf8(buf).map_err(|_| invalid())
            }
            Self::Sessions { .. } => Err(failure(1, "Sessions are not available in this release.")),
            Self::Account { args } if args.first().is_some_and(|s| s == "add") => {
                accounts::run(ctx.root, &args)
            }
            Self::Account { args } if args.first().is_some_and(|s| s == "project") => {
                google_project::run(ctx.root, &args)
            }
            Self::Account { args } if args.first().is_some_and(|s| s == "import") => {
                account_import::run(ctx.root, ctx.now, &args, prompt)
            }
            Self::Account { .. } | Self::Quota { .. } => Err(failure(
                1,
                "Subscription accounts and quotas are not available in this release.",
            )),
            Self::Models { agent } => models::list(ctx, agent),
            Self::Model { args } => models::run(ctx, &args),
            Self::Visible { args } => models::visible(ctx, &args),
            Self::Sync => network::sync(ctx),
            Self::Groups => groups::run(ctx, &[]),
            Self::Group { args } => groups::run(ctx, &args),
            Self::Presets => Ok(providers::presets()),
            Self::Providers => providers::list(ctx),
            Self::Provider { args } => providers::run(ctx, &args),
            Self::Import { link, yes } => import::run(ctx, &link, yes, prompt),
            Self::GatewayKey { action } => action.unwrap_or(keys::Action::List).run(ctx),
        }
    }
}

struct Context<'a> {
    root: &'a Path,
    home: Option<&'a Path>,
    now: Timestamp,
}
impl<'a> Context<'a> {
    fn open(root: &'a Path, now: Timestamp) -> io::Result<Self> {
        if !root.is_absolute() || !root.join("v2").is_dir() {
            return Err(failure(
                1,
                "Moepie data directory is missing. Run moepie serve first.",
            ));
        }
        Ok(Self {
            root,
            home: None,
            now,
        })
    }
    fn providers(&self) -> io::Result<ProviderSet> {
        let bytes = fs_store::read(&self.root.join("v2/providers.json"))?
            .ok_or_else(|| failure(1, "Missing providers file"))?;
        ProviderSet::parse(&bytes).map_err(|_| failure(1, "Invalid providers file"))
    }
    fn frame(&self) -> io::Result<Arc<moepie_server::live::Frame>> {
        moepie_server::live::Runtime::open(self.root, Arc::new(SystemClock))
            .map(|r| r.pin())
            .map_err(|_| failure(1, "Cannot read gateway configuration"))
    }
}

fn invalid() -> io::Error {
    failure(1, "Invalid management arguments. See --help.")
}
fn safe(s: &str) -> String {
    s.replace(char::is_control, " ")
}
fn secret(value: &str) -> io::Result<String> {
    if value != "-" {
        return Ok(value.to_owned());
    }
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(65537)
        .read_line(&mut line)
        .map_err(|_| invalid())?;
    if line.len() > 65536 || line.trim().is_empty() {
        return Err(failure(1, "No key on stdin"));
    }
    Ok(line.trim().to_owned())
}
fn tokens(value: &str) -> io::Result<i64> {
    let raw = value.replace('_', "").trim().to_ascii_lowercase();
    let (num, scale) = match raw.as_bytes().last() {
        Some(b'k') => (&raw[..raw.len() - 1], 1e3),
        Some(b'm') => (&raw[..raw.len() - 1], 1e6),
        _ => (raw.as_str(), 1.),
    };
    let n = num.parse::<f64>().map_err(|_| invalid())? * scale;
    if !(0.0..i64::MAX as f64).contains(&n) {
        return Err(invalid());
    }
    Ok(n as i64)
}
fn duration(value: &str) -> io::Result<Duration> {
    let mut rest = value.strip_prefix('+').unwrap_or(value);
    if rest.is_empty() {
        return Err(invalid());
    }
    let mut secs = 0.;
    while !rest.is_empty() {
        let n = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .ok_or_else(invalid)?;
        let number = rest[..n].parse::<f64>().map_err(|_| invalid())?;
        let (unit, scale) = [
            ("h", 3600.),
            ("ms", 1e-3),
            ("m", 60.),
            ("s", 1.),
            ("us", 1e-6),
            ("µs", 1e-6),
            ("μs", 1e-6),
            ("ns", 1e-9),
        ]
        .into_iter()
        .find(|(unit, _)| rest[n..].starts_with(unit))
        .ok_or_else(invalid)?;
        secs += number * scale;
        rest = &rest[n + unit.len()..];
    }
    Duration::try_from_secs_f64(secs).map_err(|_| invalid())
}
