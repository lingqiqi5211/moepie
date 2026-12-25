use super::*;

/// Capabilities guaranteed by the earlier rules and every leaf of a target.
#[derive(Clone, Copy)]
struct Limits {
    window: u32,
    sees: bool,
    explicit: bool,
}
impl Limits {
    fn common(self, other: Self) -> Self {
        Self {
            window: match (self.window, other.window) {
                (0, n) | (n, 0) => n,
                (a, b) => a.min(b),
            },
            sees: self.sees && other.sees,
            explicit: self.explicit && other.explicit,
        }
    }
}
impl Snapshot {
    /// Apply rules to a caller's initial capability estimate. Explicit context
    /// overrides, including the smallest-window setting, take precedence later.
    pub fn apply_rules(&self, g: &Group, ms: &[Member], model: &mut catalog::Model) {
        if g.live().is_empty() {
            return;
        }
        let mut by_id = HashMap::new();
        for m in ms {
            let Some(x) = self
                .inputs
                .catalog
                .lookup(&format!("{}/{}", m.provider, m.model))
            else {
                continue;
            };
            let limits = Limits {
                window: x.model.context,
                sees: x.images && x.model.image_input != Some(false),
                explicit: x.model.image_input.is_some(),
            };
            for path in std::iter::once(m).chain(&m.also) {
                by_id
                    .entry(&path.id)
                    .and_modify(|l: &mut Limits| *l = l.common(limits))
                    .or_insert(limits);
            }
        }
        let mut earlier_see = true;
        let mut earlier_window = u32::MAX;
        for r in g.live().iter().filter(|r| !r.pause) {
            let Some(first) = by_id.get(&r.target).copied() else {
                break;
            };
            let Some(x) = r
                .more
                .iter()
                .try_fold(first, |acc, id| Some(acc.common(*by_id.get(id)?)))
            else {
                break;
            };
            let alone = r.effort.is_empty()
                && r.agents.is_empty()
                && r.intent.is_empty()
                && !r.compact
                && r.time.is_none()
                && !r.by_folder();
            if alone && r.images && r.tokens == 0 && x.sees && earlier_see && !model.images {
                model.images = true;
                model.image_input = x.explicit.then_some(true);
            }
            if alone
                && !r.images
                && r.tokens != 0
                && x.window > model.context
                && earlier_window > model.context
            {
                let too_short = ms.iter().any(|m| {
                    !r.targets().any(|id| id == &m.id)
                        && by_id
                            .get(&m.id)
                            .is_some_and(|l| l.window > 0 && i64::from(l.window) < r.tokens)
                });
                if !too_short {
                    model.context = x.window.min(earlier_window)
                }
            }
            earlier_see &= x.sees;
            earlier_window = earlier_window.min(x.window);
        }
    }
}
