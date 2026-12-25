//! Normalize the requested name and supply request facts to core routing.
use super::*;
use moepie_protocol::ir::{Content, Part, Role};

#[derive(Default)]
pub(super) struct Aliases {
    flat: HashMap<String, Option<String>>,
    dashed: HashMap<String, Option<String>>,
    desktop: HashMap<String, String>,
}
fn insert(map: &mut HashMap<String, Option<String>>, alias: String, id: &str) {
    map.entry(alias)
        .and_modify(|v| {
            if v.as_deref() != Some(id) {
                *v = None
            }
        })
        .or_insert_with(|| Some(id.into()));
}
/// Served includes private providers. Only the public catalog supplies Desktop
/// numbers and suggestions. The group index also checks actual login state.
pub(super) fn models(
    generation: &Generation,
) -> impl Iterator<Item = (&moepie_core::catalog::Entry, bool)> {
    generation.providers.providers.iter().flat_map(|p| {
        let hidden = moepie_core::catalog::Discovery::read(p).is_ok_and(|d| d.unlisted);
        generation
            .catalog
            .listing(&p.id)
            .into_iter()
            .flat_map(|list| &list.exposed)
            .filter_map(|e| generation.groups.lookup(&e.id))
            .map(move |e| (e, hidden))
    })
}
impl Aliases {
    pub fn new(generation: &Generation) -> Self {
        let mut aliases = Self::default();
        for (entry, hidden) in generation
            .groups
            .entries()
            .iter()
            .map(|g| (&g.entry, false))
            .chain(models(generation))
        {
            let id = &entry.id;
            insert(&mut aliases.flat, id.replace('/', "~"), id);
            if let Some(alias) = dashed(id) {
                insert(&mut aliases.dashed, alias, id);
            }
            if hidden
                || (!generation.groups.unlisted(id).is_empty()
                    && !generation
                        .providers
                        .get(&entry.provider)
                        .is_some_and(|p| p.account_only))
            {
                continue;
            }
            let hash = id.bytes().fold(0xcbf29ce484222325_u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
            });
            aliases
                .desktop
                .entry(format!("{:010}", hash % 10_000_000_000))
                .or_insert_with(|| id.clone());
        }
        aliases
    }
    fn desktop(&self, id: &str) -> Option<&str> {
        let number = ["anthropic/magpie-", "mythos-magpie-", "claude-magpie-"]
            .iter()
            .find_map(|p| id.strip_prefix(*p))
            .or_else(|| {
                id.strip_prefix("magpie-")?
                    .split_once(".anthropic.")
                    .map(|pair| pair.0)
            })?;
        self.desktop.get(number).map(String::as_str)
    }
}
fn dashed(id: &str) -> Option<String> {
    let lower = id.to_ascii_lowercase();
    let mut out = id.as_bytes().to_vec();
    for (at, _) in lower.match_indices("claude-") {
        let rest = &lower[at + 7..];
        let Some(("opus" | "sonnet" | "haiku" | "fable" | "mythos", version)) =
            rest.split_once('-')
        else {
            continue;
        };
        let start = id.len() - version.len();
        for (i, b) in version.bytes().enumerate() {
            if b.is_ascii_digit() {
                continue;
            }
            if b != b'.'
                || i == 0
                || !version
                    .as_bytes()
                    .get(i + 1)
                    .is_some_and(u8::is_ascii_digit)
            {
                break;
            }
            out[start + i] = b'-';
        }
    }
    (out != id.as_bytes()).then(|| String::from_utf8(out).expect("ASCII punctuation only"))
}

pub(super) fn name(
    generation: &Generation,
    dir: &Directory,
    ask: &Query<'_>,
) -> Result<(String, String), NoRoute> {
    let groups = &generation.groups;
    let raw = ask.model.trim();
    if raw.is_empty() {
        return Err(explain::error(
            400,
            "invalid request: model must be a nonempty string",
        ));
    }
    if raw
        .split_once('/')
        .is_some_and(|(p, m)| p.is_empty() || m.is_empty())
    {
        return Err(explain::error(
            400,
            "invalid request: expected provider/model with both parts nonempty",
        ));
    }
    let raw = raw.strip_suffix("[1m]").unwrap_or(raw);
    let aliases = &dir.aliases;
    let id = groups.canonical_ref(raw);
    let (mut base, mut effort) = groups.member_effort(&id);
    if effort.contains('+') {
        base = &id;
        effort.clear();
    }
    if effort.is_empty()
        && let Some((prefix, level)) = id.rsplit_once(':')
        && level.eq_ignore_ascii_case("off")
        && !prefix.is_empty()
    {
        let alt = format!("{prefix}:none");
        if !groups.member_effort(&alt).1.is_empty() {
            base = prefix;
            effort = "none".into();
        }
    }
    let real = aliases
        .desktop(base)
        .or_else(|| {
            let flat = aliases.flat.get(base)?.as_deref()?;
            groups.resolve(base).is_none().then_some(flat)
        })
        .or_else(|| {
            if groups.lookup(base).is_some() || groups.find(base).is_some() {
                return None;
            }
            aliases.dashed.get(base).and_then(Option::as_deref)
        })
        .or_else(|| {
            base.strip_prefix("anthropic/")
                .filter(|_| groups.resolve(base).is_none())
        })
        .unwrap_or(base);
    Ok((real.into(), effort))
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((prefix, tail)) = rest.split_once('&') {
        out.push_str(prefix);
        rest = tail;
        if let Some(i) = tail.bytes().take(12).position(|b| b == b';') {
            let entity = &tail[..i];
            let value = match entity {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => entity
                    .strip_prefix('#')
                    .and_then(|s| match s.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok(),
                        None => s.parse().ok(),
                    })
                    .and_then(char::from_u32),
            };
            if let Some(ch) = value {
                out.push(ch);
                rest = &tail[entity.len() + 1..];
                continue;
            }
        }
        out.push('&');
    }
    out.push_str(rest);
    out
}
fn directory(text: &str, folder: &mut String) {
    if !text.contains("irectory: ") && !text.contains("<cwd>") {
        return;
    }
    let mut best = None;
    let mut take = |i: usize, value: &str| {
        if best.is_none_or(|at| i > at) && !value.trim().is_empty() {
            *folder = unescape(value).trim().into();
            best = Some(i);
        }
    };
    let mut at = 0;
    for line in text.split('\n') {
        if let Some(v) = line
            .strip_prefix(" - ")
            .unwrap_or(line)
            .strip_prefix("Primary working directory: ")
        {
            let path = v
                .split_once(" (was ")
                .filter(|_| v.ends_with(')'))
                .map_or(v, |x| x.0);
            take(at, path);
        }
        at += line.len() + 1;
    }
    for (at, _) in text.match_indices("<cwd>") {
        let tail = text[at + 5..].trim_start();
        if let Some((v, end)) = tail.split_once('<')
            && end.starts_with("/cwd>")
            && !v.trim().contains('\n')
        {
            take(at, v);
        }
    }
    let mut rest = text;
    while let Some((_, block)) = rest.split_once("<env>") {
        let Some((body, tail)) = block.split_once("</env>") else {
            break;
        };
        let mut at = text.len() - block.len();
        for line in body.split('\n') {
            if let Some(path) = line.trim_start().strip_prefix("Working directory: ") {
                take(at, path);
                break;
            }
            at += line.len() + 1;
        }
        rest = tail;
    }
}

pub fn work_dir(req: &Request) -> String {
    let mut folder = String::new();
    for part in req.instructions.iter().chain(
        req.turns
            .iter()
            .filter(|t| t.role != Role::Assistant)
            .flat_map(|t| &t.parts),
    ) {
        if let Content::Text(text) = &part.content {
            directory(text, &mut folder);
        }
    }
    folder
}
fn length(part: &Part) -> usize {
    match &part.content {
        Content::Text(s) | Content::Thinking(s) => s.len(),
        Content::Call {
            name, arguments, ..
        } => name.len() + arguments.len(),
        Content::Result { parts, .. } => parts.iter().map(length).sum(),
        _ => 0,
    }
}
pub(super) fn facts(view: &View<'_>, ask: &Query<'_>) -> RuleRequest {
    let mut q = view.facts.clone();
    q.at = Some(view.planning.now);
    if let Some(req) = ask.request {
        if q.folder.is_empty() {
            q.folder = work_dir(req);
        }
        q.thinking |= req.thinking == Some(true);
        if q.effort.is_empty() {
            q.effort = req.effort.clone().unwrap_or_default();
        }
        q.images |= req
            .turns
            .iter()
            .flat_map(|t| &t.parts)
            .any(|p| matches!(p.content, Content::Image { .. }));
        if q.tokens == 0 {
            let body: usize = req
                .instructions
                .iter()
                .chain(req.turns.iter().flat_map(|t| &t.parts))
                .map(length)
                .sum();
            let tools: usize = req
                .tools
                .iter()
                .map(|t| {
                    t.name.len()
                        + t.description.len()
                        + t.schema.as_ref().map_or(0, |v| v.to_string().len())
                })
                .sum();
            q.tokens = ((body + tools) / 4) as i64;
        }
    }
    q
}

fn context(work: &Expansion<'_>, m: &Member) -> i64 {
    work.generation
        .groups
        .lookup(&format!("{}/{}", m.provider, m.model))
        .map_or(0, |e| i64::from(e.model.context))
}
fn contexts(work: &Expansion<'_>, ms: &[Member]) -> HashMap<String, i64> {
    let mut result = HashMap::new();
    for m in ms {
        let n = context(work, m);
        for member in std::iter::once(m).chain(&m.also) {
            let limit = result.entry(member.id.clone()).or_insert(n);
            if n > 0 && (*limit == 0 || n < *limit) {
                *limit = n;
            }
            if let Some(leaf) = member.path.last() {
                result.entry(leaf.clone()).or_insert(n);
            }
        }
    }
    result
}
fn decide(
    work: &Expansion<'_>,
    group: &Group,
    ms: &[Member],
    path: &[String],
) -> Result<AppliedRule, PlanError> {
    let Some((session, table)) = work.view.session else {
        let hit = routes::decide_rule(
            group,
            &work.facts,
            routes::Turn::Start,
            0,
            &contexts(work, ms),
        );
        return Ok(AppliedRule {
            path: path.to_vec(),
            key: None,
            decision: affinity::RuleDecision {
                hit,
                ..Default::default()
            },
        });
    };
    let caller = work.view.identity.map_or("", |id| &id.key_id);
    let key = session.rule_path_key(caller, &path[0], &path[1..]);
    let Some(classified) = work.view.turns.get(path) else {
        return Err(PlanError::Need(Box::new(RuleNeed {
            path: path.to_vec(),
            key,
            group: group.clone(),
            members: ms.to_vec(),
            facts: work.facts.clone(),
        })));
    };
    let query = RuleRequest {
        intent: classified.intent.clone(),
        ..work.facts.clone()
    };
    let input = affinity::RuleInput {
        now: work.view.planning.now,
        group,
        query: &query,
        contexts: &contexts(work, ms),
        pick: &classified.effort,
    };
    let decision = table.decide_rule(key, session.turn, input, routes::Mode::Peek);
    Ok(AppliedRule {
        path: path.to_vec(),
        key: Some(key),
        decision,
    })
}
fn apply_one(
    result: &mut Plan,
    core: &mut routes::Plan,
    mut rule: AppliedRule,
    ms: &[Member],
) -> bool {
    let hit = &mut rule.decision.hit;
    let kept = result.affinity.as_ref().is_some_and(|a| a.kept.is_some());
    let prior = kept.then(|| (core.rows[0].member.at, core.rows[0].key.clone()));
    core.apply_rule(ms, hit, kept);
    let lead = &core.rows[0];
    if prior.is_some_and(|(at, k)| at != lead.member.at || k != lead.key)
        && let Some(a) = &mut result.affinity
    {
        a.kept = None;
        a.why = "rule";
    }
    let named = hit.targets.iter().find(|id| lead.member.path.contains(id));
    let direct = named.is_some_and(|id| !id.starts_with("group/"));
    result.rules.push(rule);
    direct
}
pub(super) fn active(g: &Group) -> bool {
    g.routing != "manual" && g.ruled()
}

pub(super) fn apply(
    result: &mut Plan,
    g: &Group,
    ms: &[Member],
    work: &Expansion<'_>,
) -> Result<(), PlanError> {
    if !work.ruled {
        return Ok(());
    }
    let mut core = expand::rows(result);
    let mut path = vec![g.id.clone()];
    let direct = active(g) && apply_one(result, &mut core, decide(work, g, ms, &path)?, ms);
    if !direct {
        let mut depth = 0;
        while let Some(sub) = core.rows[0].member.via.get(depth).cloned() {
            depth += 1;
            path.push(sub.id.clone());
            if !active(&sub) {
                continue;
            }
            let prefix = &core.rows[0].member.path[..depth];
            let relative: Vec<_> = ms
                .iter()
                .filter_map(|m| m.homed(prefix)?.below(depth))
                .collect();
            let rule = decide(work, &sub, &relative, &path)?;
            if apply_one(result, &mut core, rule, &relative) {
                break;
            }
        }
    }
    result.order = core.rows.into_iter().map(|r| work.candidate(r)).collect();
    Ok(())
}
impl Plan {
    /// A rule naming this member wins over an inherited failover effort.
    pub fn rule_effort<'a>(&'a self, c: &Candidate, levels: &'a [String]) -> &'a str {
        if levels.is_empty() {
            return "";
        }
        let mut pick = "";
        let m = &c.row.member;
        for rule in &self.rules {
            let hit = &rule.decision.hit;
            if hit.use_effort.is_empty()
                || !m
                    .via
                    .iter()
                    .map(|g| &g.id)
                    .take(rule.path.len() - 1)
                    .eq(&rule.path[1..])
            {
                continue;
            }
            if pick.is_empty() {
                pick = &hit.use_effort;
            }
            if hit.targets.iter().any(|target| m.path.contains(target)) {
                pick = &hit.use_effort;
                break;
            }
        }
        if pick.is_empty() {
            return "";
        }
        moepie_core::catalog::nearest_effort(pick, levels)
    }
}
pub(super) fn roomy(result: &mut Plan, work: &Expansion<'_>) {
    if work.facts.tokens <= 0 || result.order.len() < 2 {
        return;
    }
    let small = |c: &Candidate| {
        let window = context(work, &c.row.member);
        window > 0 && work.facts.tokens >= window
    };
    if result.order.iter().all(small) {
        return;
    }
    (result.small, result.order) = std::mem::take(&mut result.order)
        .into_iter()
        .partition(small);
    for c in &result.small {
        result.left.push(LeftOut {
            provider: c.provider.id.clone(),
            model: c.row.member.model.clone(),
            key: c.row.key.clone(),
            reason: Skip::Unavailable,
            detail: "context window too small".into(),
            until_ms: None,
            window: None,
        });
    }
}
