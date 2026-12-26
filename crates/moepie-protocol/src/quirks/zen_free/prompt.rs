//! OpenCode 2.4.4 system prompt and sanitized environment block for Zen free
//! requests. Time and directory inputs come from the caller; this module performs
//! no IO and never emits real usernames, home directories, or local host paths.
use crate::{
    ir::{Content, Part, Request, Role},
    request::encode::plain,
};

const PROMPT_TEMPLATE: &str = include_str!("prompt_2_4_4.txt");
const PROMPT_HEAD: &str = "You are an AI agent running in OpenCode, a coding agent harness.";
pub const DEFAULT_WORKING_DIR: &str = "/workspace";
pub const DEFAULT_TEMP_DIR: &str = "/tmp/opencode";

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Calendar date supplied by the caller for OpenCode's `Today's date:` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl Date {
    /// Convert a UTC Unix timestamp in seconds to its calendar date.
    pub fn from_unix_secs(secs: i64) -> Self {
        let days = secs.div_euclid(86_400);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
        let year = (y + i64::from(month <= 2)) as i32;
        Self { year, month, day }
    }

    /// Format as JavaScript's `Date.prototype.toDateString()` (`Mon Jan 02 2006`).
    pub fn format(self) -> String {
        let weekday = (days_from_civil(self.year, self.month, self.day) + 4).rem_euclid(7) as usize;
        let month = MONTHS
            .get(usize::from(self.month.saturating_sub(1)))
            .copied()
            .unwrap_or("Jan");
        format!(
            "{} {} {:02} {:04}",
            WEEKDAYS[weekday], month, self.day, self.year
        )
    }
}

fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Caller-supplied environment details for the `<env>` block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Environment<'a> {
    pub working_dir: &'a str,
    pub workspace_root: &'a str,
    pub git_repo: bool,
    pub platform: &'a str,
    pub temp_dir: &'a str,
}

impl Environment<'_> {
    pub fn render(&self) -> String {
        let dir = safe_path(self.working_dir, DEFAULT_WORKING_DIR);
        let root = if self.workspace_root.is_empty() {
            dir
        } else {
            safe_path(self.workspace_root, dir)
        };
        let git = if self.git_repo { "yes" } else { "no" };
        let platform = match self.platform {
            "linux" | "darwin" | "win32" => self.platform,
            _ => "linux",
        };
        let temp = safe_path(self.temp_dir, DEFAULT_TEMP_DIR);
        [
            "Here is some useful information about the environment you are running in:".to_owned(),
            "<env>".to_owned(),
            format!("  Working directory: {dir}"),
            format!("  Workspace root folder: {root}"),
            format!("  Is directory a git repo: {git}"),
            format!("  Platform: {platform}"),
            format!(
                "  Prefer {temp} over generic system temporary directories such as /tmp; it is pre-created and approved for external access."
            ),
            "</env>".to_owned(),
        ]
        .join("\n")
    }
}

/// All external inputs needed to prepare one Zen free request.
#[derive(Clone, Copy, Debug)]
pub struct RequestContext<'a> {
    pub path: &'a str,
    pub model_name: &'a str,
    pub date: Date,
    pub env: Environment<'a>,
    pub output_limit: Option<u64>,
    pub zero_cost: bool,
}

/// Return `raw` only when it is a safe, synthetic POSIX path that cannot reveal
/// a real username, home directory, Windows drive, UNC share, or host temp dir.
pub fn safe_path<'a>(raw: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "/"
        || !trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
        || trimmed.split('/').any(|seg| seg == "..")
    {
        return fallback;
    }
    let lower = trimmed.to_ascii_lowercase();
    let blocked = [
        "/users",
        "/home",
        "/root",
        "/var/folders",
        "/private/var/folders",
        "/mnt",
        "/cygdrive",
    ];
    if blocked
        .iter()
        .any(|prefix| lower == *prefix || lower.starts_with(&format!("{prefix}/")))
    {
        return fallback;
    }
    trimmed
}

/// Report whether `system` already carries OpenCode's `<env>` block.
pub fn has_environment(system: &str) -> bool {
    let Some(start) = system.find("<env>") else {
        return false;
    };
    let after_env = &system[start + "<env>".len()..];
    let Some(wd) = after_env.find("Working directory:") else {
        return false;
    };
    after_env[wd + "Working directory:".len()..].contains("</env>")
}

/// Report whether `system` already carries OpenCode 2's prompt or `<env>` block.
pub fn has_prompt(system: &str) -> bool {
    system.contains(PROMPT_HEAD) || has_environment(system)
}

/// Render OpenCode 2.4.4's system message for a Zen free model.
pub fn prompt(model_id: &str, model_name: &str, date: Date, env: &Environment<'_>) -> String {
    let display = if model_name.is_empty() {
        model_id
    } else {
        model_name
    };
    let template = PROMPT_TEMPLATE
        .replace("\r\n", "\n")
        .trim_end_matches('\n')
        .to_owned();
    template
        .replace("{{MODEL_NAME}}", display)
        .replace("{{PROVIDER_ID}}", "opencode")
        .replace("{{MODEL_ID}}", model_id)
        .replace("{{DATE}}", &date.format())
        .replace("{{ENV}}", &env.render())
}

fn has_inline_system_prompt(req: &Request) -> bool {
    req.turns
        .iter()
        .filter(|turn| turn.role == Role::User)
        .flat_map(|turn| &turn.parts)
        .any(|part| match &part.content {
            Content::Text(s) => {
                s.starts_with("<system-reminder>\n")
                    && s.ends_with("\n</system-reminder>")
                    && has_prompt(s)
            }
            _ => false,
        })
}

/// Prepend OpenCode 2.4.4's system message unless the request already carries one.
pub fn apply_prompt(req: &mut Request, model_id: &str, ctx: &RequestContext<'_>) -> bool {
    let existing = plain(&req.instructions);
    if has_prompt(&existing) || has_inline_system_prompt(req) {
        return false;
    }
    let message = prompt(model_id, ctx.model_name, ctx.date, &ctx.env);
    if existing.is_empty() {
        req.instructions = vec![Part::from(Content::Text(message))];
    } else {
        req.instructions
            .insert(0, Part::from(Content::Text(format!("{message}\n\n"))));
    }
    true
}
