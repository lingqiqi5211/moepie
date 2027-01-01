//! Distinguish a failed helper command from a successful but incomplete read.
use super::*;
use moepie_core::{accounts::Library, secrets::FixtureEvent};
use std::{io::ErrorKind, sync::Mutex, time::Instant};

#[derive(Default)]
pub(super) struct Trace(Mutex<Vec<(Duration, &'static str, FixtureEvent)>>);

pub(super) fn observed(h: &TestSandbox) -> (Codex, Arc<Trace>) {
    let trace = Arc::new(Trace::default());
    let log = Arc::clone(&trace);
    let started = Instant::now();
    let local = with_helper(h, "keyring", |program| {
        Security::observed_fixture(
            program,
            Duration::from_secs(5),
            Duration::from_secs(3),
            move |op, event| {
                log.0.lock().unwrap().push((started.elapsed(), op, event));
            },
        )
        .unwrap()
    });
    (local, trace)
}

impl Trace {
    pub(super) fn summary(&self, h: &TestSandbox) -> String {
        // The fixture also records the account for other tests. Never print it.
        let calls = fs::read_to_string(h.path("calls")).unwrap_or_default();
        let verbs: Vec<_> = calls
            .lines()
            .map(|line| {
                line.split_whitespace()
                    .next()
                    .filter(|verb| matches!(*verb, "stat" | "get" | "put" | "delete"))
                    .unwrap_or("unknown")
            })
            .collect();
        format!(
            "calls={verbs:?} events={:?}",
            self.0.lock().unwrap().as_slice()
        )
    }

    pub(super) fn assert_refused(&self, h: &TestSandbox) {
        let writes: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|&(_, op, event)| {
                if let ("put", FixtureEvent::Exit { code, .. }) = (op, event) {
                    Some(code)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(writes, [Some(0), Some(51)], "{}", self.summary(h));
    }

    pub(super) fn verify_switch(&self, h: &TestSandbox, local: &Codex, db: &Arc<Library>) {
        let result = local.switch(db, &key("two"), NOW);
        assert_eq!(result, Ok(()), "{}", self.summary(h));
        assert_eq!(calls(h, "put"), 3, "{}", self.summary(h));
        assert!(read(h, "item") == auth("ws-two", "two"));
    }
}

fn bookmarks(db: &Arc<Library>) -> [String; 2] {
    let saved = db.saved("codex").unwrap();
    ["one", "two"].map(|id| saved.get(&key(id)).unwrap().record.get().to_owned())
}

pub(super) fn checkpoint(db: &Arc<Library>) -> [SavedLogin; 2] {
    let saved = db.saved("codex").unwrap();
    ["one", "two"].map(|id| saved.get(&key(id)).unwrap())
}

pub(super) fn assert_compensated(db: &Arc<Library>, [one, two]: [SavedLogin; 2]) {
    let [now, other] = checkpoint(db);
    assert!(two.record.get() == other.record.get());
    assert_eq!(one.login.on, now.login.on);
    assert_eq!(one.login.paused, now.login.paused);
    assert_eq!(one.login.off_until, now.login.off_until);
    let row = |login: SavedLogin| serde_json::from_str::<Value>(login.record.get()).unwrap();
    let (before, after) = (row(one), row(now));
    assert!(before["auth"].is_object() && before["auth"] == after["auth"]);
    let fields = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    let mut changed = fields(&before);
    changed.extend(fields(&after));
    changed.sort();
    changed.dedup();
    changed.retain(|k| before.get(k) != after.get(k));
    println!("compensated fields={changed:?}");
    assert!(changed.iter().all(|k| matches!(
        k.as_str(),
        "on" | "paused"
            | "offUntil"
            | "agent"
            | "user"
            | "plan"
            | "seen"
            | "home"
            | "accessOnly"
            | "lapsed"
            | "refused"
    )));
}

fn recapture(marker: &str) {
    let h = home();
    let (local, trace) = observed(&h);
    let db = rotate_and_refuse(&h, &local, &trace);
    let [before, two] = checkpoint(&db);
    let item = fs::read(h.path("item")).unwrap();
    let start = trace.0.lock().unwrap().len();
    fs::write(h.path(marker), []).unwrap();
    let result = local.switch(&db, &key("two"), NOW);
    let reads: Vec<_> = trace.0.lock().unwrap()[start..]
        .iter()
        .filter_map(|&(_, op, ev)| match (op, ev) {
            ("find", FixtureEvent::Exit { code, .. }) => Some(code),
            _ => None,
        })
        .collect();
    let [after, other] = checkpoint(&db);
    println!(
        "{marker} result={result:?} find={reads:?} on={}",
        after.login.on
    );
    assert_eq!(result, Err(Error::Conflict), "{}", trace.summary(&h));
    let persistent = marker == "recapture-always";
    assert_eq!(
        reads,
        [Some(0), Some(51), Some(if persistent { 51 } else { 0 })]
    );
    assert!(two.record.get() == other.record.get());
    let auth =
        |s: SavedLogin| serde_json::from_str::<Value>(s.record.get()).unwrap()["auth"].clone();
    assert!(!before.login.on && after.login.on == persistent);
    assert!(auth(before) == auth(after));
    assert!(fs::read(h.path("item")).unwrap() == item);
    assert_eq!((calls(&h, "put"), calls(&h, "delete")), (2, 0));
    assert!(!h.path(".codex/auth.json").exists());
    if persistent {
        fs::remove_file(h.path(marker)).unwrap();
    }
    trace.verify_switch(&h, &local, &db);
}

#[test]
fn one_failed_recapture_allows_compensation() {
    recapture("recapture-once");
}

#[test]
fn persistent_recapture_failure_leaves_outgoing_state_pending() {
    recapture("recapture-always");
}

fn failed_read(marker: &str, expected: Error, op: &str, outcome: FixtureEvent) {
    let h = home();
    let (local, trace) = observed(&h);
    let db = rotate_and_refuse(&h, &local, &trace);
    let before = bookmarks(&db);
    let item = fs::read(h.path("item")).unwrap();
    let rows = fs::read(h.path("logins.json")).unwrap();
    let stat = calls(&h, "stat");
    let get = calls(&h, "get");
    if marker == "missing-program" {
        fs::rename(h.path("security"), h.path(marker)).unwrap();
    } else {
        fs::write(h.path(marker), []).unwrap();
    }
    let result = local.switch(&db, &key("two"), NOW);
    let last = trace.0.lock().unwrap().last().copied().unwrap();
    println!("{marker} result={result:?} last={last:?}");
    assert_eq!(result, Err(expected), "{}", trace.summary(&h));
    assert_eq!((last.1, last.2), (op, outcome), "{}", trace.summary(&h));
    assert_eq!(
        calls(&h, "stat") - stat,
        usize::from(marker != "missing-program")
    );
    assert_eq!(calls(&h, "get") - get, usize::from(op == "find"));
    assert_eq!(calls(&h, "put"), 2, "{}", trace.summary(&h));
    assert_eq!(calls(&h, "delete"), 0);
    assert!(fs::read(h.path("item")).unwrap() == item);
    assert!(fs::read(h.path("logins.json")).unwrap() == rows);
    assert!(bookmarks(&db) == before);
    assert!(!h.path(".codex/auth.json").exists());
    if marker == "missing-program" {
        fs::rename(h.path(marker), h.path("security")).unwrap();
    } else {
        fs::remove_file(h.path(marker)).unwrap();
    }
    trace.verify_switch(&h, &local, &db);
}

fn exit(code: i32, stdout: usize) -> FixtureEvent {
    FixtureEvent::Exit {
        code: Some(code),
        stdout,
        stderr: 0,
    }
}

#[test]
fn stat_refused_before_switch() {
    failed_read("deny-stat", Error::Unavailable, "stat", exit(51, 0));
}

#[test]
fn find_refused_before_switch() {
    failed_read("deny-read", Error::Unavailable, "find", exit(51, 0));
}

#[test]
fn empty_find_before_switch() {
    failed_read("empty-read", Error::Storage, "find", exit(0, 0));
}

#[test]
fn truncated_find_before_switch() {
    failed_read("short-read", Error::Storage, "find", exit(0, 1));
}

#[test]
fn missing_helper_before_switch() {
    failed_read(
        "missing-program",
        Error::Unavailable,
        "stat",
        FixtureEvent::Io {
            kind: ErrorKind::NotFound,
            os: Some(2),
        },
    );
}
