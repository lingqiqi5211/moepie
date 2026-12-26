//! One accepted attempt's edits. Retain in request order, never in the learning table.
use super::{Body, Fact, History, Route, SealKind, Sent, effort, output, prepare, remove, resume};
use moepie_core::outage::with_token_floor;
use moepie_protocol::string;
use serde_json::Value;

#[derive(Default)]
pub struct Replay {
    pub(super) facts: Vec<Fact>,
    pub(super) once: Option<Once>,
}

pub(super) enum Once {
    Room(u64),
    Floor(u32),
    Filled(&'static str),
    Unseal(SealKind),
    Rollback,
    Between,
    Mandatory,
    Effort(String),
}

impl Replay {
    // Like the original request body, these changes survive a new account,
    // endpoint or delay. Other edits belong only to the current visit.
    pub(crate) fn request_edit(&self) -> Option<Self> {
        let once = match self.once {
            Some(Once::Floor(n)) => Once::Floor(n),
            Some(Once::Unseal(kind)) => Once::Unseal(kind),
            _ => return None,
        };
        Some(Self {
            once: Some(once),
            ..Self::default()
        })
    }
    pub(crate) fn trial_none(&self) -> bool {
        matches!(&self.once, Some(Once::Effort(e)) if e=="none")
    }
    pub(crate) fn room(&self) -> Option<u64> {
        match self.once {
            Some(Once::Room(n)) => Some(n),
            _ => None,
        }
    }
    pub(crate) fn with_room(n: u64) -> Self {
        Self {
            once: Some(Once::Room(n)),
            ..Self::default()
        }
    }
    /// Reapply on the same route after an IR edit. This consumes no attempt.
    /// `None` means the new encoding could not be safely edited.
    pub fn apply(&self, r: Route<'_>, sent: Sent<'_>) -> Option<(Vec<u8>, Vec<String>)> {
        let (body, betas) = prepare(r, sent, &self.facts);

        let Some(edit) = &self.once else {
            return Some((body.into_owned(), betas));
        };
        let body = body.into_owned();
        let result = match edit {
            Once::Floor(n) => with_token_floor(&body, *n).unwrap_or(body),
            Once::Rollback => match sent.before_updates {
                Some(original) => resume::rollback(&body, original)?,
                None => body,
            },
            _ => {
                let history = if matches!(edit, Once::Unseal(_)) {
                    History::All
                } else {
                    History::Opaque
                };
                let view = Body::open(&body, r.wire, history)?;
                let mut v = view.before.clone();
                match edit {
                    Once::Room(n) => output::cap(&mut v, r.wire, *n, true),
                    Once::Filled(field) => {
                        remove(&mut v, field);
                    }
                    Once::Mandatory => effort::mandatory(&mut v),
                    Once::Between => effort::between(&mut v),
                    Once::Effort(level) => effort::set(&mut v, r.wire, level),
                    Once::Unseal(kind) => {
                        if let Some(items) = v.get_mut("input").and_then(Value::as_array_mut) {
                            items.retain(|i| match kind {
                                SealKind::Reasoning => i["type"] != "reasoning",
                                SealKind::Compaction => !matches!(
                                    string(&i["type"]),
                                    "compaction" | "compaction_summary"
                                ),
                            });
                        }
                    }
                    Once::Floor(_) | Once::Rollback => unreachable!(),
                }
                if v == view.before {
                    body
                } else {
                    view.encode(&v, &[])?
                }
            }
        };
        Some((result, betas))
    }
}
