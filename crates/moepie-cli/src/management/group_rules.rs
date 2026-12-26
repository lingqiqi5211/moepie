use super::{Edit, Group, invalid, io, problem, show, tokens, visible};
use moepie_core::{
    clock::TimeZone,
    routes::groups::{Rule, TimeWindow},
};

pub(super) const HELP: &str = "moepie group rule GROUP\nmoepie group rule add GROUP use=MODEL[,MODEL...] [tokens=N] [images] [compact] [effort=LEVEL] [use-effort=LEVEL] [agents=LIST] [intent=TEXT classifier=MODEL] [time=HH:MM-HH:MM[@ZONE]] [days=mon-fri] [folders=LIST] [except-folders=LIST] [at=N]\nmoepie group rule add GROUP pause=MODEL days=mon-fri\nmoepie group rule rm GROUP N | mv GROUP N TO | classifier GROUP MODEL\n";

pub(super) fn list(v: &str) -> Vec<String> {
    v.split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
pub(super) fn flag(v: &str) -> io::Result<bool> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "yes" | "true" | "1" => Ok(true),
        "off" | "no" | "false" | "0" => Ok(false),
        _ => Err(invalid()),
    }
}
fn place(v: &str) -> io::Result<usize> {
    v.parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .ok_or_else(invalid)
}
fn required(v: &str) -> io::Result<String> {
    let s = v.trim();
    if s.is_empty() {
        return Err(invalid());
    }
    Ok(s.into())
}
fn folders(dst: &mut Vec<String>, value: &str) -> io::Result<()> {
    let before = dst.len();
    dst.extend(
        value
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    );
    if dst.len() == before {
        return Err(invalid());
    }
    Ok(())
}
#[derive(Default)]
struct Draft {
    rule: Rule,
    at: Option<usize>,
    zone: Option<String>,
    classifier: Option<String>,
}
impl Draft {
    fn window(&mut self) -> &mut TimeWindow {
        self.rule.time.get_or_insert_with(|| TimeWindow {
            from: "00:00".into(),
            to: "00:00".into(),
            ..Default::default()
        })
    }
    fn hours(&mut self, v: &str) -> io::Result<()> {
        let (range, zone) = v.split_once('@').unwrap_or((v, ""));
        if !zone.trim().is_empty() {
            self.zone = Some(zone.trim().into());
        }
        let (from, to) = range.split_once(['-', '–']).ok_or_else(invalid)?;
        let window = self.window();
        window.from = required(from)?;
        window.to = required(to)?;
        Ok(())
    }
    fn days(&mut self, v: &str) -> io::Result<()> {
        let window = self.window();
        window.days.clear();
        for part in list(v) {
            let (first, last) = part.split_once(['-', '–']).unwrap_or((&part, &part));
            window.add_days(first, last).map_err(|_| invalid())?;
        }
        if window.days.is_empty() {
            return Err(invalid());
        }
        Ok(())
    }
    fn parse(&mut self, word: &str, member: impl Fn(&str) -> io::Result<String>) -> io::Result<()> {
        let (k, v) = word.split_once('=').unwrap_or((word, ""));
        let r = &mut self.rule;
        match k.trim().to_ascii_lowercase().as_str() {
            "use" | "model" | "to" => {
                let mut ids = v
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(member);
                r.target = ids.next().ok_or_else(invalid)??;
                r.more = ids.collect::<io::Result<_>>()?;
            }
            "pause" | "skip" => {
                r.pause = true;
                r.target = member(v)?;
                r.more.clear();
            }
            "tokens" | "context" | "longer" => r.tokens = tokens(v)?,
            "images" | "image" => r.images = v.is_empty() || flag(v)?,
            "compact" | "compacting" | "compaction" => r.compact = v.is_empty() || flag(v)?,
            "effort" | "reasoning" | "thinking" => {
                r.effort = if word.contains('=') {
                    v.trim().to_lowercase()
                } else {
                    "on".into()
                }
            }
            "use-effort" | "useeffort" | "set-effort" | "seteffort" => {
                r.use_effort = required(v)?.to_lowercase()
            }
            "agents" | "agent" => r.agents = list(v),
            "intent" | "asks" | "about" => r.intent = required(v)?,
            "days" | "day" => self.days(v)?,
            "time" | "hours" | "between" => self.hours(v)?,
            "tz" | "zone" | "timezone" | "time-zone" => self.zone = Some(required(v)?),
            "folders" | "folder" | "in" | "project" | "projects" => folders(&mut r.folders, v)?,
            "except-folders" | "except-folder" | "exceptfolders" | "not-in" | "outside" => {
                folders(&mut r.except_folders, v)?
            }
            "classifier" | "classify" | "by" => self.classifier = Some(required(v)?),
            "at" => self.at = Some(place(v)?),
            _ => return Err(invalid()),
        }
        Ok(())
    }
    fn insert(mut self, g: &mut Group) -> io::Result<()> {
        match (&mut self.rule.time, self.zone) {
            (Some(w), zone) => {
                w.zone = zone
                    .unwrap_or_else(|| TimeZone::system().iana_name().unwrap_or_default().into())
            }
            (None, Some(_)) => return Err(invalid()),
            _ => (),
        }
        if let Some(classifier) = self.classifier {
            g.classifier = classifier;
        }
        let at = self.at.unwrap_or(g.rules.len()).min(g.rules.len());
        g.rules.insert(at, self.rule);
        Ok(())
    }
}
impl Edit<'_> {
    pub(super) fn rule(&self, args: &[String]) -> io::Result<String> {
        if let [name] = args {
            return Ok(show(self.s, self.s.named_group(name).map_err(problem)?));
        }
        let [verb, name, words @ ..] = args else {
            return Err(invalid());
        };
        let mut g = visible(self.s, name)?;
        let index = |v: &str| {
            place(v).and_then(|i| {
                if i < g.rules.len() {
                    Ok(i)
                } else {
                    Err(invalid())
                }
            })
        };
        match (verb.as_str(), words) {
            ("add" | "new", _) => {
                let mut draft = Draft::default();
                for word in words {
                    draft.parse(word, |v| {
                        self.s
                            .select_member(&g, v, true)
                            .map(String::from)
                            .map_err(problem)
                    })?;
                }
                draft.insert(&mut g)?;
            }
            ("rm" | "remove" | "delete", [from]) => {
                g.rules.remove(index(from)?);
            }
            ("mv" | "move", [from, to]) => {
                let (from, to) = (index(from)?, index(to)?);
                let rule = g.rules.remove(from);
                g.rules.insert(to, rule);
            }
            ("classifier" | "classify", [id]) if g.rules.iter().any(|r| !r.intent.is_empty()) => {
                g.classifier = required(id)?
            }
            _ => return Err(invalid()),
        }
        let id = g.id.clone();
        self.saved(self.s.save(g).map_err(problem)?, &id)
    }
}
