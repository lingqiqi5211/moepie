//! Only the budget worker owns the ledger. Borrow it under the same lock that
//! seals admission and takes the final count, never across an await or DB I/O.
use moepie_core::usage::{CompletedCall, SqliteLedger};
use std::{
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::Notify;

struct State {
    db: Weak<SqliteLedger>,
    closing: bool,
    active: usize,
    missing: usize,
}

pub(super) struct Writer {
    state: Mutex<State>,
    idle: Notify,
}

pub(super) struct Direct {
    writer: Arc<Writer>,
    // A provider ticket may become a paid handoff, but until then the key
    // and provider represent one outstanding call, counted by the key.
    counted: bool,
}

impl Writer {
    pub fn new(db: &Arc<SqliteLedger>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                db: Arc::downgrade(db),
                closing: false,
                active: 0,
                missing: 0,
            }),
            idle: Notify::new(),
        })
    }

    pub fn enter(self: &Arc<Self>, counted: bool) -> Option<Direct> {
        let mut state = self.state.lock().unwrap();
        if state.closing {
            return None;
        }
        state.active += usize::from(counted);
        Some(Direct {
            writer: self.clone(),
            counted,
        })
    }

    pub async fn drain(&self) {
        self.state.lock().unwrap().closing = true;
        let wait = async {
            while self.state.lock().unwrap().active != 0 {
                self.idle.notified().await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), wait).await;
    }

    pub fn seal(&self) -> usize {
        let mut state = self.state.lock().unwrap();
        state.closing = true;
        state.db = Weak::new();
        state.missing + state.active
    }
}

impl Direct {
    pub fn append(mut self, call: CompletedCall) {
        let mut state = self.writer.state.lock().unwrap();
        if let Some(db) = state.db.upgrade() {
            if db.try_append(call).is_err() {
                state.missing += 1;
            }
        } else if !self.counted {
            // An additional paid handoff after the shutdown deadline.
            eprintln!("gateway: 1 uncommitted usage call after shutdown");
        }
        if self.counted {
            self.counted = false;
            self.writer.release(&mut state);
        }
    }
}

impl Writer {
    fn release(&self, state: &mut State) {
        state.active -= 1;
        if state.closing && state.active == 0 {
            self.idle.notify_one();
        }
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        if self.counted {
            self.writer.release(&mut self.writer.state.lock().unwrap());
        }
    }
}
