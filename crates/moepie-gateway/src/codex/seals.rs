//! Stage 4. Evidence comes from the caller's scoped affinity and usage records.
//! Apply to ready, held, capped and unlisted candidates before selecting a pin.
use crate::{
    affinity::policy::same_vendor,
    plan::{Candidate, Credential},
};
use moepie_protocol::quirks::{
    Rules,
    codex::{self, Account, Reader, Target, VendorOptions},
};
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

pub type DigestKey = [u8; 32];
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Writer {
    pub provider: String,
    /// Stable PlanRow key, never a display label or raw API key.
    pub key: String,
    pub model: String,
}
impl Writer {
    pub fn of(c: &Candidate) -> Self {
        Self {
            provider: c.provider.id.clone(),
            key: c.row.key.clone(),
            model: c.row.member.model.clone(),
        }
    }
    pub fn pool(&self) -> bool {
        self.provider == "codex" && self.key.starts_with("codex@")
    }
    fn accepts(&self, c: &Candidate) -> bool {
        self.provider == c.provider.id
            && if self.pool() {
                account(c) == Account::Codex
            } else {
                same_vendor(c, &self.key, &self.model)
            }
    }
}
fn account(c: &Candidate) -> Account {
    match &c.credential {
        Credential::Account { agent, .. } => match agent.as_str() {
            "codex" => Account::Codex,
            "copilot" => Account::Copilot,
            _ => Account::Other,
        },
        _ => Account::None,
    }
}

/// `responses` must reflect the model, endpoint, key protocol and learned
/// refusals. Never infer per-model availability from the provider alone.
#[derive(Clone, Copy)]
pub struct Route<'a> {
    pub candidate: &'a Candidate,
    pub responses: bool,
}
impl Route<'_> {
    pub fn carrier(self) -> bool {
        self.responses && account(self.candidate) != Account::Other
    }
    pub fn native(self) -> bool {
        self.carrier() && self.candidate.provider.options.native_compaction
    }
    fn agent(self, answers: &[String]) -> Reader {
        let c = self.candidate;
        let reader = if self.responses && answers.contains(&c.provider.id) {
            Reader::SameResponsesRelay
        } else {
            Reader::Unavailable
        };
        let target = Target {
            rules: Rules::new("", "", &c.row.member.model),
            account: account(c),
        };
        if target.reads_agent(reader) {
            reader
        } else {
            Reader::AnotherCandidate
        }
    }
}

/// For a group all configured members must opt in. For a direct route pass
/// only the primary in `members`, but include fallbacks in `planned`.
pub fn native_for(members: &[Route<'_>], planned: &[Route<'_>]) -> bool {
    !members.is_empty() && members.iter().all(|r| r.native()) && planned.iter().any(|r| r.carrier())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Denied {
    Task,
    Checkpoint,
    Carrier,
}
impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Task => "No permitted account can read this sealed agent task. Use a ChatGPT account or the Responses provider that answered the lead.",
            Self::Checkpoint => "No permitted reader for the sealed checkpoint. Restore the writer or its Codex account pool, or start a new conversation.",
            Self::Carrier => "Native compaction needs a permitted Responses endpoint. Enable one or disable native compaction for future turns.",
        })
    }
}
impl std::error::Error for Denied {}

#[derive(Default)]
pub struct Requirements {
    pub task: bool,
    pub trigger: bool,
    pub checkpoints: Vec<Writer>,
    pub sealed: bool,
}
#[derive(Deserialize)]
struct Item<'a> {
    #[serde(rename = "type")]
    kind: String,
    #[serde(borrow)]
    encrypted_content: Option<&'a RawValue>,
}
impl Item<'_> {
    fn digest(&self) -> Option<DigestKey> {
        if !matches!(self.kind.as_str(), "compaction" | "compaction_summary") {
            return None;
        }
        let enc: String = serde_json::from_str(self.encrypted_content?.get()).ok()?;
        if enc.is_empty() || codex::is_local_checkpoint(&enc) {
            return None;
        }
        Some(Sha256::digest(enc).into())
    }
}
pub fn checkpoint(raw: &RawValue) -> Option<DigestKey> {
    serde_json::from_str::<Item>(raw.get()).ok()?.digest()
}

impl Requirements {
    /// Inspect top-level items only. Unknown external checkpoints still require
    /// a native carrier. Never discard an older checkpoint on a writer change.
    pub fn inspect(body: &[u8], mut lookup: impl FnMut(DigestKey) -> Option<Writer>) -> Self {
        #[derive(Deserialize)]
        struct Input<'a> {
            #[serde(borrow)]
            input: Vec<&'a RawValue>,
        }
        let mut req = Self {
            task: codex::has_sealed_agent(body),
            ..Self::default()
        };
        if let Ok(input) = serde_json::from_slice::<Input>(body) {
            for item in input
                .input
                .into_iter()
                .filter_map(|v| serde_json::from_str::<Item>(v.get()).ok())
            {
                req.trigger |= item.kind == "compaction_trigger";
                if let Some(key) = item.digest() {
                    req.sealed = true;
                    if let Some(w) = lookup(key) {
                        req.checkpoints.push(w);
                    }
                }
            }
        }
        req
    }
    /// `answers` lists the providers that answered this lead or conversation.
    pub fn eligible(&self, route: Route<'_>, answers: &[String]) -> Result<Reader, Denied> {
        if self.trigger && !route.carrier() {
            return Err(Denied::Carrier);
        }
        if self.sealed
            && (!route.carrier()
                || self.checkpoints.iter().any(|w| !w.accepts(route.candidate))
                || self.checkpoints.is_empty() && !route.native())
        {
            return Err(Denied::Checkpoint);
        }
        if !self.task {
            return Ok(Reader::Unavailable);
        }
        let reader = route.agent(answers);
        if reader == Reader::AnotherCandidate {
            return Err(Denied::Task);
        }
        Ok(reader)
    }
    /// Only after all permitted lanes lack a reader. The protocol layer can
    /// replace an ordinary MESSAGE, but rejects task and unknown headers.
    pub fn without_reader(&self, body: Vec<u8>) -> Result<Vec<u8>, Denied> {
        if self.sealed {
            return Err(Denied::Checkpoint);
        }
        if self.trigger {
            return Err(Denied::Carrier);
        }
        let target = Target {
            rules: Rules::new(moepie_protocol::vendor::OPENAI_API, "", ""),
            account: Account::None,
        };
        target
            .for_vendor(body, VendorOptions::default())
            .map_err(|_| Denied::Task)
    }
}
