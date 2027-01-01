//! Executors publish results. Only the agent loop takes them, either for a
//! direct tool response, an explicit wait or a completion reminder.
use super::{
    Agent, AgentRunContext,
    inbox::Inbox,
    llm::AvailableTools,
    messages::ToolCall,
    tools::{Batch, ToolOutput},
};
use crate::common::{events::BlockKind, panic_boundary};
use serde_json::json;
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Clone)]
pub(super) struct Job {
    pub id: String,
    tool: String,
    state: Arc<Mutex<State>>,
}

enum State {
    Running(Option<Inbox>),
    Ready(io::Result<ToolOutput>),
    Delivered,
}

impl Job {
    pub fn new(tool: &str, notify: Option<Inbox>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            tool: tool.to_owned(),
            state: Arc::new(Mutex::new(State::Running(notify))),
        }
    }

    pub fn complete(&self, result: io::Result<ToolOutput>) {
        let mut state = self.state.lock().unwrap();
        let State::Running(notify) = &*state else {
            return;
        };
        if let Some(inbox) = notify {
            inbox.completed(self.id.clone());
        }
        *state = State::Ready(result);
    }

    pub fn mark_delivered(&self) {
        *self.state.lock().unwrap() = State::Delivered;
    }

    pub fn pending(&self) -> bool {
        matches!(*self.state.lock().unwrap(), State::Running(_))
    }
    fn ready(&self) -> bool {
        matches!(*self.state.lock().unwrap(), State::Ready(_))
    }

    fn take(&self) -> io::Result<ToolOutput> {
        let mut state = self.state.lock().unwrap();
        if matches!(*state, State::Running(_)) {
            return Ok(ToolOutput::receipt(
                json!({"job_id": self.id, "status": "running"}).to_string(),
                "",
            ));
        }
        match std::mem::replace(&mut *state, State::Delivered) {
            State::Ready(result) => result,
            _ => Ok(ToolOutput::receipt(
                json!({"job_id": self.id, "status": "already_delivered"}).to_string(),
                "",
            )),
        }
    }
}

// A foreground batch owns the PTY until completion. Never detach a worker on
// early return, cancellation or a failed HTTP continuation.
pub(super) struct RunJobs<'a> {
    context: &'a AgentRunContext,
    foreground: HashMap<String, Job>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for RunJobs<'_> {
    fn drop(&mut self) {
        self.context.inbox.close();
        if self.foreground.values().any(Job::pending) {
            self.context.cancellation.cancel();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl<'a> RunJobs<'a> {
    pub fn new(context: &'a AgentRunContext) -> Self {
        Self {
            context,
            foreground: HashMap::new(),
            worker: None,
        }
    }

    pub fn outstanding(&self) -> bool {
        self.foreground
            .values()
            .any(|j| !matches!(*j.state.lock().unwrap(), State::Delivered))
    }

    pub fn tools(&self) -> AvailableTools {
        if self.outstanding() {
            AvailableTools::WaitOnly
        } else if !self.foreground.is_empty() || self.context.background.has_jobs(self.context) {
            AvailableTools::WithWait
        } else {
            AvailableTools::Normal
        }
    }

    pub fn notify(&self, id: &str) -> Option<(&str, io::Result<ToolOutput>)> {
        let job = self.foreground.get(id)?;
        job.ready().then(|| (job.tool.as_str(), job.take()))
    }

    pub fn await_event(&self) {
        let c = self.context;
        loop {
            let revision = c.inbox.revision();
            if c.inbox.has_input()
                || c.cancellation.cancel_if_interrupted()
                || self.foreground.values().any(Job::ready)
            {
                return;
            }
            c.inbox.wait(revision, &c.cancellation, Duration::MAX);
        }
    }

    fn wait(&self, call: &ToolCall) -> io::Result<ToolOutput> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Args {
            job_id: String,
        }
        let Ok(Args { job_id }) = serde_json::from_str(&call.function.arguments) else {
            return Ok(ToolOutput::text("wait requires a single string job_id"));
        };
        let c = self.context;
        let foreground = self.foreground.get(&job_id);
        let Some(job) = foreground
            .cloned()
            .or_else(|| c.background.lookup(c, &job_id))
        else {
            return Ok(ToolOutput::text(
                "Unknown or expired job_id. Do not restart the command automatically.",
            ));
        };
        if let Some(sink) = &c.output {
            sink.message(BlockKind::ToolPreview, &format!("• wait({job_id})\n"))?;
        }
        if foreground.is_none() {
            let mut state = job.state.lock().unwrap();
            if let State::Running(waiter) = &mut *state {
                *waiter = Some(c.inbox.clone());
            }
        }
        loop {
            let rev = c.inbox.revision();
            if c.cancellation.cancel_if_interrupted()
                || !job.pending()
                || c.inbox.has_input()
                || self.foreground.values().any(Job::ready)
            {
                break;
            }
            c.inbox.wait(rev, &c.cancellation, Duration::MAX);
        }
        if foreground.is_none() {
            let mut state = job.state.lock().unwrap();
            if let State::Running(waiter) = &mut *state {
                *waiter = None;
            }
        }
        if c.cancellation.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        job.take()
    }

    pub fn dispatch(&mut self, agent: &Agent, calls: &[ToolCall]) -> Vec<io::Result<ToolOutput>> {
        let first = &calls[0];
        if first.function.name == "wait" {
            return vec![self.wait(first)];
        }
        if self.outstanding() {
            return vec![Ok(ToolOutput::text(
                "Skipped: a foreground job is outstanding. Answer the user or wait for its result before starting other tools.",
            ))];
        }
        let batch = Batch::plan(agent, calls);
        // Background launch already supervises its own process and yields
        // on inbox input, even during the initial preview window.
        let mut c = self.context.clone();
        // Automatic compaction can rotate the session between batches.
        if let Some(logger) = &agent.logger {
            c.logger = Some(logger.clone());
        }
        if batch.background() || !self.context.inbox.is_open() {
            return batch.run(&c);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let jobs: Vec<_> = calls[..batch.len()]
            .iter()
            .map(|call| Job::new(&call.function.name, Some(self.context.inbox.clone())))
            .collect();
        let publish = jobs.clone();
        let (started, startup) = std::sync::mpsc::channel();
        let handle = thread::Builder::new()
            .name("theseus-tools".into())
            .spawn(move || {
                let _ = started.send(());
                if let Err(error) = panic_boundary::catch(|| batch.publish(&c, &publish)) {
                    for job in publish {
                        job.complete(Err(io::Error::other(error.clone())));
                    }
                }
            });
        match handle {
            Ok(handle) => self.worker = Some(handle),
            Err(err) => return vec![Err(err)],
        }
        // A follow-up may already be queued when the worker is scheduled.
        // Only issue running receipts once it has accepted the batch.
        if startup.recv().is_err() {
            return vec![Err(io::Error::other("tool worker failed to start"))];
        }
        let c = self.context;
        loop {
            let rev = c.inbox.revision();
            if !jobs.iter().any(Job::pending)
                || c.inbox.has_input()
                || c.cancellation.cancel_if_interrupted()
            {
                break;
            }
            c.inbox.wait(rev, &c.cancellation, Duration::MAX);
        }
        let mut results = Vec::new();
        for job in jobs {
            if c.cancellation.is_cancelled() {
                results.push(Err(io::ErrorKind::Interrupted.into()));
                continue;
            }
            let result = job.take();
            if !matches!(*job.state.lock().unwrap(), State::Delivered) {
                self.foreground.insert(job.id.clone(), job);
            }
            results.push(result);
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::events::{EventSink, OutputEvent};

    fn wait_for(id: &str) -> ToolCall {
        serde_json::from_value(json!({
            "id":"wait", "type":"function",
            "function":{"name":"wait", "arguments":json!({"job_id":id}).to_string()}
        }))
        .unwrap()
    }

    #[test]
    fn another_completion_releases_wait_and_each_result_has_one_recipient() {
        let mut context = AgentRunContext::default();
        let (sink, events) = EventSink::channel(context.cancellation.clone());
        context.output = Some(sink);
        let mut jobs = RunJobs::new(&context);
        let a = Job::new("read_file", Some(context.inbox.clone()));
        let b = Job::new("read_file", Some(context.inbox.clone()));
        for job in [&a, &b] {
            jobs.foreground.insert(job.id.clone(), job.clone());
        }
        let other = b.clone();
        let worker = thread::spawn(move || {
            let observed = loop {
                match events.recv_timeout(Duration::from_secs(3)) {
                    Ok(event)
                        if matches!(event.event, OutputEvent::BytesAppended { ref bytes, .. }
                        if String::from_utf8_lossy(bytes).contains("wait(")) =>
                    {
                        break true;
                    }
                    Ok(_) => {}
                    Err(_) => break false,
                }
            };
            other.complete(Ok(ToolOutput::text("second")));
            assert!(observed);
            events
        });
        let result = jobs.wait(&wait_for(&a.id)).unwrap();
        let _events = worker.join().unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result.text).unwrap(),
            json!({"status":"running","job_id":a.id})
        );
        assert_eq!(jobs.notify(&b.id).unwrap().1.unwrap().text, "second");
        assert!(jobs.notify(&b.id).is_none());
        a.complete(Ok(ToolOutput::text("first")));
        assert_eq!(jobs.wait(&wait_for(&a.id)).unwrap().text, "first");
        assert!(jobs.notify(&a.id).is_none());
        assert!(!jobs.outstanding());
        for job in [a, b] {
            assert!(
                jobs.wait(&wait_for(&job.id))
                    .unwrap()
                    .text
                    .contains("already_delivered")
            );
        }
        assert!(
            jobs.wait(&wait_for("unknown"))
                .unwrap()
                .text
                .contains("Unknown")
        );
    }
}
