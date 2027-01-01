//! One mailbox per Run. The mutex orders input, request commit, batch dispatch
//! and job completions. No I/O or tool execution under this lock.
use crate::common::{cancellation::CancellationEvent, events::OperationId};
use std::{
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

const MAX_PENDING: usize = 32;
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Clone, Default)]
pub(crate) struct Inbox(Arc<Shared>);

impl std::fmt::Debug for Inbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inbox").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    input: tokio::sync::Notify,
}

#[derive(Default)]
struct State {
    owner: Option<OperationId>,
    pending: Vec<Event>,
    bytes: usize,
    revision: u64,
}

pub(super) enum Event {
    User(String),
    Done(String),
}

impl Inbox {
    pub(super) fn open(&self, id: OperationId) {
        self.0.state.lock().unwrap().owner = Some(id);
    }

    pub(super) fn is_open(&self) -> bool {
        self.0.state.lock().unwrap().owner.is_some()
    }

    pub(crate) fn submit(&self, id: OperationId, text: &str) -> bool {
        let mut s = self.0.state.lock().unwrap();
        if s.owner != Some(id)
            || text.is_empty()
            || text.len() > MAX_BYTES - s.bytes
            || s.count() >= MAX_PENDING
        {
            return false;
        }
        s.bytes += text.len();
        s.pending.push(Event::User(text.to_owned()));
        s.revision += 1;
        self.0.input.notify_one();
        self.0.changed.notify_all();
        true
    }

    pub(crate) fn count(&self) -> usize {
        self.0.state.lock().unwrap().count()
    }
    pub(super) fn has_input(&self) -> bool {
        self.0.state.lock().unwrap().bytes != 0
    }

    pub(super) async fn interrupted(&self) {
        // A permit from an earlier request may still be present.
        while !self.has_input() {
            self.0.input.notified().await;
        }
    }

    pub(super) fn drain(&self) -> Vec<Event> {
        let mut s = self.0.state.lock().unwrap();
        s.bytes = 0;
        std::mem::take(&mut s.pending)
    }

    // Linearization point for dispatch and terminal replies. A later submit
    // either yields the authorized batch or stays in the editor.
    pub(super) fn commit(&self, finish: bool) -> bool {
        let mut s = self.0.state.lock().unwrap();
        if s.bytes != 0 {
            return false;
        }
        if finish {
            s.owner = None;
        }
        true
    }

    pub(super) fn close(&self) {
        self.0.state.lock().unwrap().owner = None;
    }

    pub(super) fn completed(&self, id: String) {
        let mut s = self.0.state.lock().unwrap();
        s.pending.push(Event::Done(id));
        s.revision += 1;
        self.0.changed.notify_all();
    }

    pub(super) fn wake(&self) {
        self.0.state.lock().unwrap().revision += 1;
        self.0.changed.notify_all();
    }

    pub(super) fn revision(&self) -> u64 {
        self.0.state.lock().unwrap().revision
    }

    pub(super) fn wait(&self, revision: u64, cancel: &CancellationEvent, limit: Duration) {
        // The signal handler only sets an atomic flag. Bound the SIGINT
        // checkpoint even when the process has no terminal event loop.
        let s = self.0.state.lock().unwrap();
        let _guard = self
            .0
            .changed
            .wait_timeout_while(s, limit.min(Duration::from_millis(50)), |s| {
                s.revision == revision && !cancel.is_cancelled()
            })
            .unwrap();
    }
}

impl State {
    fn count(&self) -> usize {
        self.pending
            .iter()
            .filter(|e| matches!(e, Event::User(_)))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_active_run_accepts_followups_and_commit_is_atomic() {
        let q = Inbox::default();
        let id = OperationId::next();
        q.open(id);
        assert!(!q.submit(OperationId::next(), "old"));
        assert!(!q.submit(id, &"x".repeat(MAX_BYTES + 1)));
        for i in 0..MAX_PENDING {
            assert!(q.submit(id, &i.to_string()));
        }
        assert!(!q.submit(id, "overflow"));
        assert!(!q.commit(true));
        for (i, e) in q.drain().into_iter().enumerate() {
            assert!(matches!(e,Event::User(t) if t==i.to_string()));
        }
        assert!(q.commit(true));
        assert!(!q.submit(id, "late"));
    }
}
