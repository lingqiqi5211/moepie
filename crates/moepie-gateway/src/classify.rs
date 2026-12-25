//! Classifier input and shared answers. The caller owns transport and account restrictions.
use moepie_core::{
    clock::Clock,
    routes::groups::{Group, RuleRequest},
};
use moepie_protocol::ir::{Content, Request, Role, Turn};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashMap,
    fmt::Write,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

pub const ROUTER_AGENT: &str = "magpie-router/1";
const KEEP_MS: i64 = 600_000;
const REST_MS: i64 = 30_000;
const MAX: usize = 4096;
const LEVELS: [(&str, &str); 4] = [
    (
        "low",
        "Little to think about: a greeting, a question answered from what is already known, a mechanical or one-line change, running a command",
    ),
    (
        "medium",
        "Some thought: an ordinary bug fix or a small feature in code already understood",
    ),
    (
        "high",
        "Careful thought: a change across several files, a bug whose cause is not known yet, a design choice with trade-offs",
    ),
    (
        "xhigh",
        "Deep thought: a subtle bug (concurrency, performance, security), an architecture or algorithm to design, a long multi-step plan",
    ),
];
const INTENT: &str = "You route a user's message to a coding assistant. Given numbered kinds and the user's message, answer with the number of the kind that fits the message best. The kinds may be topics, or levels such as how hard or how big a request is; when they are levels, every message has one, a greeting or a question about the assistant included. Answer 0 only when the message is plainly none of the kinds. Answer with the number only.";
const EFFORT: &str = "You judge how much reasoning a coding assistant needs to handle a user's message well. Given numbered levels and the user's message, answer with the number of the level it needs. Answer with the number only.";

#[derive(Clone, Debug, Default)]
pub struct Before {
    pub intent: String,
    pub effort: String,
    pub user: String,
    pub reply: String,
}
#[derive(Clone, Debug, Default)]
pub struct Question {
    pub model: String,
    pub intents: Vec<String>,
    pub previous: Before,
    pub effort: bool,
    pub text: String,
    /// Opaque authorization scope, never a credential.
    pub scope: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Intent,
    Effort,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verdict {
    pub intent: String,
    pub effort: String,
    pub score: f64,
    pub sure: f64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Transport,
    Timeout,
    Spent,
    InvalidAnswer,
    Cancelled,
    Resting,
}
#[derive(Clone, Debug, Default)]
pub struct Decision {
    pub verdict: Verdict,
    pub cached: bool,
    pub failure: Option<Failure>,
}

fn cut(s: String, head: usize, tail: usize) -> String {
    let Some((end, _)) = s.char_indices().nth(head) else {
        return s;
    };
    let Some((start, _)) = s.char_indices().rev().nth(tail - 1) else {
        return s;
    };
    if start <= end {
        return s;
    }
    if head == 0 {
        format!("…{}", &s[start..])
    } else {
        format!("{}\n…\n{}", &s[..end], &s[start..])
    }
}
/// Use the same user-word filter as session identification on already masked input.
pub fn context(req: &Request, clean: impl Fn(&str) -> Cow<'_, str>) -> (String, Before) {
    let said = |m: &Turn| {
        m.parts
            .iter()
            .filter_map(|part| {
                let Content::Text(text) = &part.content else {
                    return None;
                };
                let value = if m.role == Role::User {
                    clean(text)
                } else {
                    Cow::Borrowed(text.trim())
                };
                (!value.is_empty()).then(|| value.into_owned())
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut text = String::new();
    let mut prev = Before::default();
    for turn in req.turns.iter().rev() {
        match turn.role {
            Role::User if text.is_empty() => text = cut(said(turn), 3000, 1000),
            Role::User => {
                prev.user = cut(said(turn), 750, 250);
                if !prev.user.is_empty() {
                    break;
                }
            }
            Role::Assistant if !text.is_empty() && prev.reply.is_empty() => {
                prev.reply = cut(said(turn), 0, 1000)
            }
            _ => {}
        }
    }
    (text, prev)
}
impl Before {
    fn write(&self, b: &mut String) {
        if self.user.is_empty() && self.reply.is_empty() {
            return;
        }
        b.push_str("\nWhat came before the user's message, in the same conversation, to judge a short follow-up (go on, yes, fix that) by:\n");
        for (tag, value) in [
            ("previous_user_message", &self.user),
            ("previous_assistant_reply", &self.reply),
        ] {
            if !value.is_empty() {
                writeln!(b, "<{tag}>\n{value}\n</{tag}>").unwrap();
            }
        }
    }
}
impl Question {
    /// Only call for a new turn. The affinity table handles held turns.
    pub fn for_group(
        group: &Group,
        query: &RuleRequest,
        mut previous: Before,
        text: String,
        think_off: bool,
    ) -> Self {
        let intents = group.intents(query);
        let effort = group.routing != "manual"
            && group.effort == "auto"
            && (query.thinking || !query.effort.is_empty())
            && !think_off;
        if !intents.contains(&previous.intent) {
            previous.intent.clear();
        }
        if !effort {
            previous.effort.clear();
        }
        Self {
            model: group.classifier.clone(),
            intents,
            previous,
            effort,
            text,
            scope: String::new(),
        }
    }
    fn kinds(&self) -> String {
        let mut b = String::from("Kinds:\n");
        for (i, kind) in self.intents.iter().enumerate() {
            writeln!(b, "{}. {kind}", i + 1).unwrap();
        }
        self.previous.write(&mut b);
        if let Some(i) = self.intents.iter().position(|v| v == &self.previous.intent) {
            let n = i + 1;
            writeln!(b,"\nThe user's message before this one, in the same conversation, was of kind {n}. A message that only carries on from it — go on, yes, do it, fix that — is of kind {n} too; one that asks for something of its own is of the kind that fits it.").unwrap();
        }
        b
    }
    fn levels(&self) -> String {
        let mut b = String::from("Levels:\n");
        for (i, (name, what)) in LEVELS.iter().enumerate() {
            writeln!(b, "{}. {name}: {what}", i + 1).unwrap();
        }
        self.previous.write(&mut b);
        if let Some(i) = LEVELS
            .iter()
            .position(|(name, _)| *name == self.previous.effort)
        {
            let n = i + 1;
            writeln!(b,"\nThe user's message before this one, in the same conversation, needed level {n}. A message that only carries on from it — go on, yes, do it — needs level {n} too.").unwrap();
        }
        b
    }
    pub fn body(&self, task: Task, reasoning: &str) -> Value {
        let (system, mut b, end) = match task {
            Task::Intent => (
                INTENT,
                self.kinds(),
                "The number of the kind that fits it best (0 only if none does):",
            ),
            Task::Effort => (EFFORT, self.levels(), "The number of the level it needs:"),
        };
        write!(
            b,
            "\nThe user's message:\n<message>\n{}\n</message>\n\n{end}",
            self.text
        )
        .unwrap();
        let mut v = json!({"model":self.model,"stream":false,"temperature":0,"max_tokens":2048,
            "messages":[{"role":"system","content":system},{"role":"user","content":b}]});
        if !reasoning.is_empty() {
            v["reasoning_effort"] = reasoning.into();
        }
        v
    }
    pub fn parse(&self, intent: &str, effort: &str) -> Result<Verdict, Failure> {
        let mut answer = Verdict::default();
        if !self.intents.is_empty() {
            let n = number(intent)?;
            if n != 0 {
                answer.intent = self
                    .intents
                    .get(n - 1)
                    .ok_or(Failure::InvalidAnswer)?
                    .clone();
            }
        }
        if self.effort {
            let index = number(effort)?
                .checked_sub(1)
                .ok_or(Failure::InvalidAnswer)?;
            answer.effort = LEVELS.get(index).ok_or(Failure::InvalidAnswer)?.0.into();
            answer.score = index as f64;
        }
        Ok(answer)
    }
    fn key(&self) -> Key {
        let mut hash = Sha256::new();
        let p = &self.previous;
        for field in [
            &self.model,
            &self.scope,
            &p.intent,
            &p.effort,
            &p.user,
            &p.reply,
            &self.text,
        ] {
            field_hash(&mut hash, field);
        }
        hash.update([self.effort as u8]);
        for intent in &self.intents {
            field_hash(&mut hash, &intent.to_lowercase());
        }
        hash.finalize().into()
    }
}
fn field_hash(hash: &mut Sha256, field: &str) {
    hash.update((field.len() as u64).to_be_bytes());
    hash.update(field);
}
fn number(answer: &str) -> Result<usize, Failure> {
    answer
        .split(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse().ok())
        .ok_or(Failure::InvalidAnswer)
}

type Key = [u8; 32];
fn scoped(scope: &str, name: &str) -> Key {
    let mut hash = Sha256::new();
    field_hash(&mut hash, scope);
    field_hash(&mut hash, name);
    hash.finalize().into()
}
type Answer = Result<Verdict, Failure>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Problem {
    pub failure: Failure,
    pub at_ms: i64,
}
/// Listener state. Only digests, verdicts and failure kinds survive completion.
/// One receiver per outstanding question. The leader owns the sole sender.
#[derive(Default)]
struct State {
    cache: HashMap<Key, (i64, Verdict)>,
    pending: HashMap<Key, watch::Receiver<Option<Answer>>>,
    // Scope + model, or scope + group with its current model. Each map
    // evicts its oldest entry at MAX across all authorization scopes.
    rest: HashMap<Key, Problem>,
    last: HashMap<Key, Problem>,
    groups: HashMap<Key, (Key, Problem)>,
}
fn insert<K: Eq + std::hash::Hash + Clone, V>(
    map: &mut HashMap<K, V>,
    key: K,
    value: V,
    at: impl Fn(&V) -> i64,
) {
    if map.len() >= MAX
        && !map.contains_key(&key)
        && let Some(old) = map
            .iter()
            .min_by_key(|(_, v)| at(v))
            .map(|(k, _)| k.clone())
    {
        map.remove(&old);
    }
    map.insert(key, value);
}
/// The routing context of a single classification. The budget belongs to
/// the incoming request and is shared by all its nested groups.
pub struct Inquiry<'a> {
    pub agent: &'a str,
    pub group: &'a str,
    pub question: &'a Question,
}

pub struct Classifier {
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
}
struct Leader<'a> {
    owner: &'a Classifier,
    key: Key,
    send: watch::Sender<Option<Answer>>,
}
impl Drop for Leader<'_> {
    fn drop(&mut self) {
        // Also runs on cancellation and unwinding. Dropping send releases all waiters.
        self.owner.lock().pending.remove(&self.key);
    }
}
enum Lookup<'a> {
    Hit(Verdict),
    Wait(watch::Receiver<Option<Answer>>),
    Lead(Leader<'a>),
    Rest,
}
impl Classifier {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            state: Mutex::default(),
        }
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn lookup(&self, q: &Question, model: Key) -> Lookup<'_> {
        let key = q.key();
        let now = self.clock.now().as_millisecond();
        let mut s = self.lock();
        if let Some((at, v)) = s.cache.get(&key)
            && now.saturating_sub(*at) < KEEP_MS
        {
            return Lookup::Hit(v.clone());
        }
        if let Some(rx) = s.pending.get(&key) {
            return Lookup::Wait(rx.clone());
        }
        if s.rest
            .get(&model)
            .is_some_and(|p| now.saturating_sub(p.at_ms) < REST_MS)
        {
            return Lookup::Rest;
        }
        s.rest.remove(&model);
        let (send, rx) = watch::channel(None);
        s.pending.insert(key, rx);
        Lookup::Lead(Leader {
            owner: self,
            key,
            send,
        })
    }
    fn record(&self, key: Key, model: Key, answer: &Answer) {
        let now = self.clock.now().as_millisecond();
        let mut s = self.lock();
        match answer {
            Ok(v) => {
                s.rest.remove(&model);
                s.last.remove(&model);
                insert(&mut s.cache, key, (now, v.clone()), |v| v.0);
            }
            Err(failure) => {
                let p = Problem {
                    failure: *failure,
                    at_ms: now,
                };
                if matches!(failure, Failure::Transport | Failure::Timeout) {
                    insert(&mut s.rest, model, p, |p| p.at_ms);
                }
                insert(&mut s.last, model, p, |p| p.at_ms);
            }
        }
    }
    pub fn failure(&self, scope: &str, model: &str) -> Option<Problem> {
        self.lock().last.get(&scoped(scope, model)).copied()
    }
    pub fn group_failure(&self, scope: &str, group: &str, model: &str) -> Option<Problem> {
        let model = scoped(scope, model);
        self.lock()
            .groups
            .get(&scoped(scope, group))
            .filter(|(m, _)| *m == model)
            .map(|(_, p)| *p)
    }
    fn decision(&self, group: &str, q: &Question, answer: Answer, shared: bool) -> Decision {
        let group = scoped(&q.scope, group);
        let now = self.clock.now().as_millisecond();
        let mut s = self.lock();
        match answer {
            Ok(verdict) => {
                s.groups.remove(&group);
                Decision {
                    verdict,
                    cached: shared,
                    failure: None,
                }
            }
            Err(failure) => {
                let model = scoped(&q.scope, &q.model);
                let problem = s
                    .last
                    .get(&model)
                    .copied()
                    .filter(|p| failure == Failure::Resting || p.failure == failure)
                    .unwrap_or(Problem {
                        failure,
                        at_ms: now,
                    });
                insert(&mut s.groups, group, (model, problem), |v| v.1.at_ms);
                let mut decision = Decision {
                    failure: Some(failure),
                    ..Default::default()
                };
                if q.intents.contains(&q.previous.intent) {
                    decision.verdict.intent.clone_from(&q.previous.intent);
                }
                decision
            }
        }
    }
    /// Mark Wait::Classifier around this whole call, including shared waits.
    /// The callback performs transport only. Internal calls use ROUTER_AGENT.
    pub async fn classify<F>(
        &self,
        inquiry: Inquiry<'_>,
        budget: &mut Budget,
        ask: impl FnOnce() -> F,
    ) -> Decision
    where
        F: Future<Output = Result<Verdict, Failure>>,
    {
        let Inquiry {
            agent,
            group,
            question: q,
        } = inquiry;
        if agent == ROUTER_AGENT
            || q.model.is_empty()
            || q.text.is_empty()
            || (!q.effort && q.intents.is_empty())
        {
            return Decision::default();
        }
        let model = scoped(&q.scope, &q.model);
        let (answer, shared) = match self.lookup(q, model) {
            Lookup::Hit(v) => (Ok(v), true),
            Lookup::Rest => (Err(Failure::Resting), false),
            Lookup::Wait(mut rx) => {
                let answer = budget
                    .run(async {
                        rx.changed().await.map_err(|_| Failure::Cancelled)?;
                        rx.borrow().clone().unwrap_or(Err(Failure::Cancelled))
                    })
                    .await;
                (answer, true)
            }
            Lookup::Lead(leader) => {
                let answer = budget.run(async { ask().await }).await;
                self.record(leader.key, model, &answer);
                let _ = leader.send.send_replace(Some(answer.clone()));
                (answer, false)
            }
        };
        self.decision(group, q, answer, shared)
    }
}
/// Share one wait budget across classifier calls in a single request.
pub struct Budget {
    limit: Duration,
    deadline: Option<Instant>,
}
impl Budget {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            deadline: None,
        }
    }
    pub async fn run<F>(&mut self, future: F) -> Result<Verdict, Failure>
    where
        F: Future<Output = Result<Verdict, Failure>>,
    {
        let now = Instant::now();
        let end = *self.deadline.get_or_insert_with(|| now + self.limit);
        if end <= now {
            return Err(Failure::Spent);
        }
        let timeout = if end - now < self.limit {
            Failure::Spent
        } else {
            Failure::Timeout
        };
        tokio::time::timeout_at(end, future)
            .await
            .map_err(|_| timeout)?
    }
}
