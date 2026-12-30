//! Optional usage reads belong to the listener that scheduled them. The
//! project associated with a quota window stays private to the account host.
use super::{Ready, SeatState};
use std::sync::{Arc, Mutex, Weak};
use tokio::task::JoinSet;

pub(super) struct Window {
    user: String,
    project: Option<String>,
    scope: Arc<()>,
}

impl SeatState {
    pub(super) fn has_window(&self) -> bool {
        self.window
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|w| Arc::weak_count(&w.scope) != 0)
    }

    // Only the seat holds a strong reference. Requests and late replies
    // cannot keep the old project's sampled rest alive after an edit.
    pub(super) fn window(&self, ready: &Ready) -> Weak<()> {
        let user = &ready.row.login.user;
        let project = ready.token.unified.is_none().then_some(&ready.project);
        let mut current = self.window.lock().unwrap();
        if let Some(w) = current.as_ref()
            && &w.user == user
            && w.project.as_ref() == project
        {
            return Arc::downgrade(&w.scope);
        }
        let window = current.insert(Window {
            user: user.clone(),
            project: project.cloned(),
            scope: Arc::new(()),
        });
        Arc::downgrade(&window.scope)
    }
}

pub(in crate::gateway) struct UsageTasks(Mutex<Option<JoinSet<()>>>);

impl Default for UsageTasks {
    fn default() -> Self {
        Self(Mutex::new(Some(JoinSet::new())))
    }
}

impl UsageTasks {
    pub(super) fn spawn(&self, read: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.0.lock().unwrap();
        if let Some(tasks) = tasks.as_mut() {
            while tasks.try_join_next().is_some() {}
            tasks.spawn(read);
        }
    }

    pub(in crate::gateway) async fn shutdown(&self) {
        let pending = self.0.lock().unwrap().take();
        if let Some(mut tasks) = pending {
            tasks.shutdown().await;
        }
    }
}
