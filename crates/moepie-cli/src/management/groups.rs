use super::{Context, failure, fields, invalid, tokens};
use moepie_core::routes::groups::{Config, Error, Group, GroupFile, Snapshot, is_pattern};
use std::io;

#[path = "group_rules.rs"]
mod rules;

fn problem(e: Error) -> io::Error {
    match e {
        Error::Invalid(_)
        | Error::Rule(..)
        | Error::InUse
        | Error::Exists
        | Error::Missing
        | Error::Conflict => failure(1, e.to_string()),
        _ => failure(1, "Cannot read or save routing groups"),
    }
}
fn label(g: &Group) -> String {
    let route = if g.routing.is_empty() {
        "smart"
    } else {
        &g.routing
    };
    let affinity = if g.affinity.is_empty() {
        "auto"
    } else {
        &g.affinity
    };
    format!(
        "group/{}\t{}\t{}\t{}\t{} models{}{}\n",
        g.id,
        g.name,
        route,
        affinity,
        g.members.len(),
        if g.auto { " · found" } else { "" },
        if g.hidden { " · removed" } else { "" }
    )
}
fn show(s: &Snapshot, g: &Group) -> String {
    let mut out = label(g);
    for id in &g.members {
        let mut line = format!("  {id}");
        if g.fast.contains(id) {
            line.push_str(":fast");
        }
        if g.routing == "manual" && g.picked() == id {
            line.push_str(" · picked");
        }
        if g.weight(id) > 1 {
            line.push_str(&format!(" · weight {}", g.weight(id)));
        }
        if g.matched.contains(id) {
            line.push_str(" · matched");
        }
        out.push_str(&format!("{line}\n"));
    }
    for (pattern, n) in s.pattern_report(g) {
        out.push_str(&format!("  {pattern} · {} matches\n", n.unwrap_or(0)));
    }
    for (key, value) in [
        ("family", g.family.as_str()),
        ("classifier", &g.classifier),
        ("effort", &g.effort),
        ("levels", &g.levels.join(",")),
    ] {
        if !value.is_empty() {
            out.push_str(&format!("  {key}={value}\n"));
        }
    }
    if g.unlists {
        out.push_str("  listed=no\n");
    }
    if g.context != 0 {
        out.push_str(&format!("  context={}\n", g.context));
    }
    for (i, r) in g.rules.iter().enumerate() {
        let pause = if r.pause { "pause " } else { "" };
        let effort = if r.use_effort.is_empty() {
            String::new()
        } else {
            format!(" at {}", r.use_effort)
        };
        out.push_str(&format!(
            "  {}. {} → {pause}{}{effort}\n",
            i + 1,
            r.conditions().join(" · "),
            r.uses().join(", ")
        ));
    }
    out
}
fn visible(s: &Snapshot, name: &str) -> io::Result<Group> {
    let g = s.named_group(name).map_err(problem)?;
    if g.hidden {
        return Err(failure(1, "Group removed. Use group restore first."));
    }
    Ok(g.clone())
}
fn unprefix(v: &str) -> &str {
    v.trim().strip_prefix("magpie/").unwrap_or(v.trim())
}
fn split(v: &str, whole: impl Fn(&str) -> bool) -> Vec<&str> {
    let mut result = vec![];
    for part in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if part.contains(char::is_whitespace) && !whole(part) {
            result.extend(part.split_whitespace());
        } else {
            result.push(part);
        }
    }
    result
}
fn members(s: &Snapshot, g: &mut Group, k: &str, v: &str, keep: &[String]) -> io::Result<()> {
    let remove = k.ends_with('-');
    if !k.ends_with(['+', '-']) {
        g.members.clear();
        g.matched.clear();
        g.patterns.clear();
        g.fast.clear();
    }
    let ids = split(v, |m| {
        if remove {
            s.select_member(g, s.fast_suffix(m).0, false).is_ok()
        } else {
            s.member_id(m, keep).is_ok()
        }
    });
    for raw in ids {
        let m = unprefix(raw);
        if is_pattern(m) {
            if remove {
                let i = g.patterns.iter().position(|p| p == m).ok_or_else(invalid)?;
                g.patterns.remove(i);
            } else if !g.patterns.iter().any(|p| p == m) {
                g.patterns.push(m.into());
            }
        } else if remove {
            let id = s
                .select_member(g, s.fast_suffix(m).0, false)
                .map_err(problem)?
                .to_string();
            if g.matched.contains(&id) {
                return Err(failure(1, "Remove the pattern that supplies this model."));
            }
            g.members.retain(|x| x != &id);
        } else {
            let member = s.member_id(m, keep).map_err(problem)?;
            let (base, fast) = s.fast_suffix(&member);
            let id = base.to_owned();
            if g.matched.contains(&id) {
                g.matched.retain(|x| x != &id);
                g.members.retain(|x| x != &id);
            }
            if !g.members.contains(&id) {
                g.members.push(id);
            }
            if fast {
                g.set_fast(base, true);
            }
        }
    }
    *g = s.refresh_matches(std::mem::take(g));
    Ok(())
}
fn weights(s: &Snapshot, g: &mut Group, v: &str) -> io::Result<()> {
    if v.trim().is_empty() {
        g.weights.clear();
    }
    for entry in split(v, |w| {
        w.rsplit_once('=')
            .is_some_and(|(m, _)| s.select_member(g, s.fast_suffix(m).0, false).is_ok())
    }) {
        let (m, n) = entry.rsplit_once('=').ok_or_else(invalid)?;
        let weight = n.trim().parse::<i32>().map_err(|_| invalid())?;
        if !(1..=1000).contains(&weight) {
            return Err(invalid());
        }
        let id = s
            .select_member(g, s.fast_suffix(m).0, false)
            .map_err(problem)?
            .to_string();
        g.set_weight(&id, weight);
    }
    Ok(())
}
fn pairs(s: &Snapshot, g: &mut Group, words: &[String]) -> io::Result<()> {
    let keep = g.members.clone();
    for pair in words {
        let (k, v) = pair.split_once('=').ok_or_else(invalid)?;
        let k = k.trim().to_ascii_lowercase();
        let lower = v.trim().to_ascii_lowercase();
        match k.as_str() {
            "name" => g.name = v.trim().into(),
            "id" => g.id = lower,
            "model" | "models" | "members" | "model+" | "models+" | "members+" | "model-"
            | "models-" | "members-" => members(s, g, &k, v, &keep)?,
            "routing" | "strategy" => g.routing = fields::routing(v)?,
            "stays" | "stay" | "affinity" => {
                g.affinity = match lower.as_str() {
                    "" | "default" | "auto" => "",
                    "session" => "session",
                    "turn" | "within-a-turn" => "turn",
                    "off" | "none" | "never" => "off",
                    "strict" | "strict-session" | "never-move" => "strict",
                    _ => return Err(invalid()),
                }
                .into()
            }
            "context" => {
                g.context = match lower.as_str() {
                    "" | "max" | "largest" => 0,
                    "min" | "smallest" => -1,
                    _ => tokens(v)?.try_into().map_err(|_| invalid())?,
                }
            }
            "levels" | "level" => g.levels = rules::list(v),
            "family" | "tag" => g.family = v.trim().into(),
            "listed" => {
                g.unlists = match lower.as_str() {
                    "yes" => false,
                    "no" => true,
                    _ => return Err(invalid()),
                }
            }
            "effort" | "reasoning" => {
                g.effort = match lower.as_str() {
                    "auto" | "jev" => "auto",
                    "" | "agent" | "off" => "",
                    _ => return Err(invalid()),
                }
                .into()
            }
            "classifier" | "classify" => g.classifier = unprefix(v).into(),
            "pick" | "use" => {
                g.pick = s.select_member(g, v, false).map_err(problem)?.into();
                g.routing = "manual".into();
            }
            "fast" => {
                let ids = split(v, |m| s.select_member(g, s.fast_suffix(m).0, false).is_ok());
                g.fast = ids
                    .iter()
                    .map(|m| {
                        s.select_member(g, s.fast_suffix(m).0, false)
                            .map(String::from)
                    })
                    .collect::<Result<_, _>>()
                    .map_err(problem)?;
            }
            "weight" | "weights" => weights(s, g, v)?,
            _ => return Err(invalid()),
        }
    }
    Ok(())
}
struct Edit<'a> {
    ctx: &'a Context<'a>,
    s: &'a Snapshot,
}
impl Edit<'_> {
    fn write(&self, c: Config) -> io::Result<()> {
        let store = GroupFile::open(&self.ctx.root.join("v2/groups.json")).map_err(problem)?;
        store
            .replace(&self.s.config().revision(), c)
            .map_err(problem)?;
        Ok(())
    }
    fn saved(&self, c: Config, id: &str) -> io::Result<String> {
        let g = c.groups.iter().find(|g| g.id == id).ok_or_else(invalid)?;
        let text = show(self.s, &self.s.refresh_matches(g.clone()));
        self.write(c)?;
        Ok(format!("✓ saved {text}"))
    }
    fn appended(&self, c: Config) -> io::Result<String> {
        let id = c.groups.last().ok_or_else(invalid)?.id.clone();
        self.saved(c, &id)
    }
    fn add(&self, name: &str, words: &[String]) -> io::Result<String> {
        if name.contains('=') {
            return Err(invalid());
        }
        let mut g = Group {
            name: name.trim().into(),
            ..Default::default()
        };
        pairs(self.s, &mut g, words)?;
        let id = if g.id.is_empty() {
            self.s
                .groups()
                .iter()
                .find(|o| !o.hidden && o.name.eq_ignore_ascii_case(&g.name))
                .map(|o| o.id.clone())
        } else {
            Some(g.id.clone())
        };
        let c = self.s.save_named(g).map_err(problem)?;
        if let Some(id) = id {
            self.saved(c, &id)
        } else {
            self.appended(c)
        }
    }
    fn change(&self, name: &str, words: &[String]) -> io::Result<String> {
        let mut g = visible(self.s, name)?;
        pairs(self.s, &mut g, words)?;
        g.prune_rules();
        let id = g.id.clone();
        self.saved(self.s.save(g).map_err(problem)?, &id)
    }
    fn automatic(&self, args: &[String]) -> io::Result<String> {
        let mut c = self.s.config().clone();
        if let Some((verb, words)) = args.split_first() {
            match verb.to_ascii_lowercase().as_str() {
                "skip" if words.is_empty() => (),
                "skip" if words.len() == 1 && words[0].eq_ignore_ascii_case("none") => {
                    c.set_skip(&[])
                }
                "skip" => {
                    let set = self.ctx.providers()?;
                    let ids = words
                        .iter()
                        .map(|id| id.trim().to_lowercase())
                        .collect::<Vec<_>>();
                    if ids.iter().any(|id| set.get(id).is_none()) {
                        return Err(invalid());
                    }
                    c.set_skip(&ids);
                }
                _ if words.is_empty() => {
                    c = self.s.set_auto(rules::flag(verb)?).map_err(problem)?
                }
                _ => return Err(invalid()),
            }
            if !(verb.eq_ignore_ascii_case("skip") && words.is_empty()) {
                self.write(c.clone())?;
            }
        }
        let status = if c.no_auto_groups { "off" } else { "on" };
        Ok(format!(
            "automatic groups {status} · skip {}\n",
            c.auto_group_skip.join(", ")
        ))
    }
    fn template(&self, args: &[String]) -> io::Result<String> {
        let all = self.s.suggested_templates();
        let Some((kind, name)) = args.split_first() else {
            return Ok(all
                .iter()
                .map(|t| {
                    format!(
                        "{}\t{}\t{}\t{}\n",
                        t.kind,
                        t.need,
                        t.group.members.join(", "),
                        t.why
                    )
                })
                .collect());
        };
        let t = all
            .into_iter()
            .find(|t| kind.eq_ignore_ascii_case(&t.kind) || kind.eq_ignore_ascii_case(&t.group.id))
            .ok_or_else(invalid)?;
        self.appended(self.s.add_template(t, &name.join(" ")).map_err(problem)?)
    }
    fn dispatch(&self, verb: &str, args: &[String]) -> io::Result<String> {
        match (verb, args) {
            ("add" | "new", [name, words @ ..]) => self.add(name, words),
            ("set" | "edit", [name, words @ ..]) if !words.is_empty() => self.change(name, words),
            ("pick" | "use", [name, m]) => self.change(name, &[format!("pick={m}")]),
            ("copy" | "duplicate" | "dup" | "clone", [name, rest @ ..]) => {
                let g = visible(self.s, name)?;
                self.appended(self.s.copy(&g.id, &rest.join(" ")).map_err(problem)?)
            }
            ("rm" | "remove" | "delete", ids) if !ids.is_empty() => {
                let ids = ids
                    .iter()
                    .map(|name| visible(self.s, name).map(|g| g.id))
                    .collect::<io::Result<Vec<_>>>()?;
                self.write(self.s.delete(&ids).map_err(problem)?)?;
                Ok(format!("✓ removed {}\n", ids.join(", ")))
            }
            ("restore" | "unhide", [name]) => {
                let mut c = self.s.config().clone();
                let raw = self.s.canonical_ref(unprefix(name));
                let name = raw.strip_prefix("group/").unwrap_or(&raw);
                let id = c
                    .removed()
                    .find(|id| id.eq_ignore_ascii_case(name))
                    .ok_or_else(invalid)?
                    .to_owned();
                c.show(&id);
                self.write(c)?;
                Ok(format!("✓ restored group/{id}\n"))
            }
            ("template" | "templates" | "tpl", _) => self.template(args),
            ("auto" | "found", _) => self.automatic(args),
            ("rule" | "rules", _) => self.rule(args),
            ("show", [name]) => Ok(show(self.s, self.s.named_group(name).map_err(problem)?)),
            (
                "add" | "new" | "show" | "rm" | "remove" | "delete" | "set" | "edit" | "restore"
                | "unhide" | "pick" | "use" | "copy" | "clone" | "dup" | "duplicate",
                _,
            ) => Err(invalid()),
            (name, []) => Ok(show(self.s, self.s.named_group(name).map_err(problem)?)),
            _ => Err(invalid()),
        }
    }
}
pub(super) fn run(ctx: &Context<'_>, args: &[String]) -> io::Result<String> {
    if let [verb, _, rest @ ..] = args
        && matches!(verb.as_str(), "set" | "edit")
        && rest.iter().any(|kv| {
            kv.split_once('=')
                .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("id"))
        })
    {
        return Err(failure(
            1,
            "This release cannot rename group IDs. Create a new group and then remove the old one.",
        ));
    }
    if let [v, rest @ ..] = args
        && matches!(v.as_str(), "rule" | "rules")
        && (rest.is_empty() || rest[0] == "help")
    {
        return Ok(rules::HELP.into());
    }
    let frame = ctx.frame()?;
    let s = &frame.generation.groups;
    let Some((verb, words)) = args.split_first() else {
        let mut text = String::new();
        for g in s.groups() {
            text.push_str(&label(g));
        }
        if text.is_empty() {
            text.push_str("No routing groups yet. Use moepie group add.\n");
        }
        return Ok(clean(&text));
    };
    Edit { ctx, s }
        .dispatch(verb, words)
        .map(|text| clean(&text))
}
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && !matches!(c, '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect()
}
