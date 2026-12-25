use super::*;
use regex_lite::Regex;
use std::collections::HashSet;

pub(super) fn pattern(s: &str) -> bool {
    s.trim().starts_with("re:") || s.contains('*')
}
fn compile(p: &str) -> Result<Regex, Error> {
    let re = if let Some(s) = p.strip_prefix("re:") {
        if s.trim().is_empty() {
            return Err(Error::Invalid("empty expression"));
        }
        s.to_owned()
    } else {
        let mut re = String::new();
        for ch in p.chars() {
            match ch {
                '*' => re.push_str(".*"),
                '.' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$' | '\\' => {
                    re.push('\\');
                    re.push(ch)
                }
                _ => re.push(ch),
            }
        }
        re
    };
    Regex::new(&format!("(?i)^(?:{re})$")).map_err(|_| Error::Invalid("member expression"))
}
pub(super) fn clean(patterns: Vec<String>) -> Result<Vec<String>, Error> {
    let mut out = vec![];
    for p in patterns {
        let id = p.trim().strip_prefix("magpie/").unwrap_or(p.trim());
        if id.is_empty() || out.iter().any(|x| x == id) {
            continue;
        }
        if !pattern(id) {
            return Err(Error::Invalid("expected a member pattern"));
        }
        compile(id)?;
        out.push(id.to_string());
    }
    Ok(out)
}
impl Group {
    pub(super) fn own_members(&mut self) {
        self.members.retain_mut(|m| {
            *m = m.trim().into();
            if self.matched.contains(m) {
                return false;
            }
            if pattern(m) {
                self.patterns.push(m.clone());
                return false;
            }
            true
        });
        self.matched.clear();
    }
}
impl Snapshot {
    /// Report each original expression separately. An unsupported expression
    /// in an imported file must be distinguishable from a valid empty match.
    pub fn pattern_report<'a>(&self, g: &'a Group) -> Vec<(&'a str, Result<usize, Error>)> {
        g.patterns
            .iter()
            .map(|p| {
                let hits =
                    compile(p).map(|x| self.models.iter().filter(|e| x.is_match(&e.id)).count());
                (p.as_str(), hits)
            })
            .collect()
    }
    /// Count-only view for validated patterns. Use `pattern_report` for files.
    pub fn pattern_hits(&self, g: &Group) -> Vec<usize> {
        self.pattern_report(g)
            .into_iter()
            .map(|(_, hits)| hits.unwrap_or_default())
            .collect()
    }
    pub(super) fn matches(&self, g: &Group) -> Vec<String> {
        if g.patterns.is_empty() {
            return vec![];
        }
        let re: Vec<_> = g.patterns.iter().filter_map(|p| compile(p).ok()).collect();
        let mut seen: HashSet<&str> = g.members.iter().map(|m| self.member_effort(m).0).collect();
        self.models
            .iter()
            .filter(|e| re.iter().any(|x| x.is_match(&e.id)) && seen.insert(&e.id))
            .map(|e| e.id.clone())
            .collect()
    }
    pub(super) fn with_matches(&self, mut g: Group) -> Group {
        if !g.patterns.is_empty() {
            g.matched = self.matches(&g);
            g.members.extend(g.matched.iter().cloned());
            if !g.placed.is_empty() {
                g.members = placed(&g.members, &g.placed)
            }
        }
        g
    }
}
fn placed(members: &[String], order: &[String]) -> Vec<String> {
    let mut have: HashSet<_> = members.iter().collect();
    order
        .iter()
        .chain(members)
        .filter(|v| have.remove(*v))
        .cloned()
        .collect()
}
/// Keep live hits in their slots while reordering the explicitly submitted members.
pub(super) fn over(members: &[String], before: &[String], given: &[String]) -> Vec<String> {
    if before.is_empty() {
        return vec![];
    }
    let mut order = vec![];
    for m in given {
        if members.contains(m) && !order.contains(m) {
            order.push(m.clone())
        }
    }
    let mut seq = vec![];
    for m in before {
        if members.contains(m) && !seq.contains(m) {
            seq.push(m.clone())
        }
    }
    for m in &order {
        if !seq.contains(m) {
            let at = seq
                .iter()
                .rposition(|v| order.contains(v))
                .map_or(0, |i| i + 1);
            seq.insert(at, m.clone())
        }
    }
    let mut seq = placed(members, &seq);
    let mut iter = order.iter();
    for m in &mut seq {
        if order.contains(m)
            && let Some(v) = iter.next()
        {
            m.clone_from(v)
        }
    }
    if seq == members { vec![] } else { seq }
}
