use super::*;
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Answer {
    name: String,
    id: String,
    summary: String,
    members: Vec<String>,
    routing: String,
    weights: BTreeMap<String, i32>,
    rules: Vec<Rule>,
    classifier: String,
    roles: BTreeMap<String, String>,
    unmet: Vec<String>,
}
fn clean(id: &str) -> String {
    let s = id.trim();
    s.strip_prefix("magpie/").unwrap_or(s).into()
}
impl Snapshot {
    /// Validate one model answer against the exact offers used in its prompt.
    pub fn draft(
        &self,
        answer: &str,
        offered: &[String],
        zone: &str,
        before: Option<&Group>,
    ) -> Result<Draft, Error> {
        let text = answer.split_once("</think>").map_or(answer, |(_, s)| s);
        let invalid = Error::Invalid("draft JSON");
        let mut obj: serde_json::Value =
            serde_json::from_str(share::object(text).ok_or_else(|| invalid.clone())?)
                .map_err(|_| invalid.clone())?;
        obj.as_object_mut()
            .ok_or_else(|| invalid.clone())?
            .retain(|_, v| !v.is_null());
        let a: Answer = serde_json::from_value(obj).map_err(|_| invalid)?;
        let mut known: HashSet<_> = offered.iter().cloned().collect();
        known.extend(
            self.groups
                .iter()
                .filter(|g| {
                    !g.auto && !g.hidden && !g.disabled && before.is_none_or(|b| b.id != g.id)
                })
                .map(|g| format!("group/{}", g.id)),
        );
        if let Some(g) = before {
            known.extend(g.members.iter().map(|m| self.member_effort(m).0.to_owned()))
        }
        let mut g = Group {
            name: a.name.trim().into(),
            members: validate::unique(a.members.iter().map(|s| clean(s))),
            routing: a.routing.trim().into(),
            rules: a.rules,
            classifier: clean(&a.classifier),
            weights: a.weights.into_iter().map(|(k, v)| (clean(&k), v)).collect(),
            ..Default::default()
        };
        for r in &mut g.rules {
            r.map_targets(clean);
            if let Some(t) = &mut r.time
                && t.zone.is_empty()
            {
                t.zone = zone.into()
            }
        }
        for id in g
            .members
            .iter()
            .chain(g.rules.iter().flat_map(Rule::targets))
            .chain([&g.classifier])
        {
            if !id.is_empty() && !known.contains(self.member_effort(id).0) {
                return Err(Error::Invalid("unoffered draft member"));
            }
        }
        if g.routing == "smart" {
            g.routing.clear()
        }
        if !g.routing.is_empty() && !validate::valid_routing(&g.routing) {
            return Err(Error::Invalid("draft routing"));
        }
        if g.name.is_empty() {
            g.name = "Group".into()
        }
        if let Some(old) = before.filter(|b| !b.id.is_empty()) {
            g.id.clone_from(&old.id)
        } else {
            (g.name, g.id) = self.free_name(&g.name, &refs::slug(&a.id, true))
        }
        let group = self.check(g)?;
        let roles = a
            .roles
            .into_iter()
            .map(|(k, v)| (clean(&k), v.trim().to_string()))
            .filter(|(k, v)| group.members.contains(k) && !v.is_empty())
            .collect();
        Ok(Draft {
            group,
            roles,
            summary: a.summary.trim().into(),
            unmet: a.unmet,
        })
    }
}
