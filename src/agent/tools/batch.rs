//! Adjacent reads and explicitly independent shell commands can overlap.
//! All other calls are barriers, including new tools until classified here.
use super::{AgentRunContext, ToolCall, ToolOutput, args, registry};
use crate::agent::Agent;
use std::{io, thread};

const MAX_PARALLEL: usize = 4;

fn read_only(call: &ToolCall) -> bool {
    matches!(
        call.function.name.as_str(),
        "read_file" | "shell_history" | "web_search" | "web_extract"
    )
}

fn independent_bash(call: &ToolCall) -> Option<serde_json::Value> {
    if call.function.name != "bash" {
        return None;
    }
    let args = args::parse_arguments(&call.function.arguments).ok()?;
    (args["independent"] == true
        && args["command"].is_string()
        && args.get("background").is_none_or(|v| v == false)
        && args.get("wait_seconds").is_none())
    .then_some(args)
}

pub(super) fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    run: impl Fn(&T) -> io::Result<R> + Sync,
) -> Vec<io::Result<R>> {
    debug_assert!(items.len() <= MAX_PARALLEL);
    thread::scope(|scope| {
        let handles: Vec<_> = items
            .iter()
            .map(|item| thread::Builder::new().spawn_scoped(scope, || run(item)))
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle?
                    .join()
                    .map_err(|_| io::Error::other("tool worker panicked"))?
            })
            .collect()
    })
}

/// Snapshot only the execution dependencies, never the agent trajectory.
pub(in crate::agent) struct Batch {
    calls: Vec<ToolCall>,
    local: Vec<String>,
    web: crate::agent::config::WebSearchSettings,
    mcp: crate::agent::mcp::McpManager,
}

impl Batch {
    pub fn plan(agent: &Agent, pending: &[ToolCall]) -> Self {
        let calls = &pending[..pending.len().min(MAX_PARALLEL)];
        let count = if agent
            .body
            .get("parallel_tool_calls")
            .and_then(|v| v.as_bool())
            == Some(false)
        {
            1
        } else if read_only(&calls[0]) {
            calls.iter().take_while(|c| read_only(c)).count()
        } else if agent.build_in_tools.iter().any(|t| t == "bash") {
            calls.iter().map_while(independent_bash).count().max(1)
        } else {
            1
        };
        Self {
            calls: calls[..count].to_vec(),
            local: agent.build_in_tools.clone(),
            web: agent.web_search.clone(),
            mcp: agent.mcp.clone(),
        }
    }

    pub fn len(&self) -> usize {
        self.calls.len()
    }

    pub fn background(&self) -> bool {
        let f = &self.calls[0].function;
        f.name == "bash"
            && args::parse_arguments(&f.arguments).is_ok_and(|v| v["background"] == true)
    }

    // Publish independent reads at completion, even if a sibling is still
    // running. The PTY reports a shell group's exit statuses together.
    pub fn publish(&self, context: &AgentRunContext, jobs: &[crate::agent::jobs::Job]) {
        if self.len() > 1 && read_only(&self.calls[0]) {
            let indices = (0..jobs.len()).collect::<Vec<_>>();
            let workers = parallel_map(&indices, |&i| {
                jobs[i].complete(registry::execute_tool_call(
                    &self.calls[i],
                    &self.local,
                    &self.web,
                    context,
                ));
                Ok(())
            });
            for (job, worker) in jobs.iter().zip(workers) {
                if let Err(err) = worker {
                    job.complete(Err(err));
                }
            }
            return;
        }
        let mut results = self.run(context).into_iter();
        for job in jobs {
            job.complete(
                results
                    .next()
                    .unwrap_or_else(|| Err(io::Error::other("tool worker stopped"))),
            );
        }
    }

    pub fn run(&self, context: &AgentRunContext) -> Vec<io::Result<ToolOutput>> {
        let first = &self.calls[0];
        if context.cancellation.cancel_if_interrupted() {
            return vec![Err(io::ErrorKind::Interrupted.into())];
        }
        let execute =
            |call: &ToolCall| registry::execute_tool_call(call, &self.local, &self.web, context);
        if self.len() == 1 {
            return vec![match self.mcp.execute_tool_call(first) {
                Some(result) => result.map(ToolOutput::text),
                None => execute(first),
            }];
        }
        if read_only(first) {
            return parallel_map(&self.calls, execute);
        }
        let args: Vec<_> = self.calls.iter().map_while(independent_bash).collect();
        registry::run_bash_batch(&args, context).unwrap_or_else(|err| vec![Err(err)])
    }
}

#[cfg(test)]
fn execute_batch(
    agent: &Agent,
    calls: &[ToolCall],
    context: &AgentRunContext,
) -> Vec<io::Result<ToolOutput>> {
    Batch::plan(agent, calls).run(context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentConfig, messages::ToolFunctionCall};
    use serde_json::json;

    fn call(name: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: "call".into(),
            kind: "function".into(),
            function: ToolFunctionCall {
                name: name.into(),
                arguments: arguments.into(),
            },
        }
    }

    #[test]
    fn parallel_bash_requires_explicit_boolean_opt_in() {
        let schema =
            super::super::tool_schemas(&["bash".into()], &Default::default(), &Default::default());
        let params = &schema[0]["function"]["parameters"];
        assert_eq!(params["properties"]["independent"]["default"], false);
        assert_eq!(params["required"], json!(["command"]));
        for args in [
            r#"{"command":"true"}"#,
            r#"{"command":"true","independent":false}"#,
            r#"{"command":"true","independent":"true"}"#,
            r#"{"independent":true}"#,
            r#"{"command":"true","independent":true,"background":true}"#,
            r#"{"command":"true","independent":true,"wait_seconds":0}"#,
            "{",
        ] {
            assert!(independent_bash(&call("bash", args)).is_none());
        }
        let args = r#"{"command":"true","independent":true}"#;
        assert!(independent_bash(&call("bash", args)).is_some());
        for name in ["edit_file", "write_file", "mcp__server__tool", "other"] {
            let item = call(name, args);
            assert!(!read_only(&item));
            assert!(independent_bash(&item).is_none());
        }
    }

    #[test]
    fn parallel_read_batches_stop_at_barriers_respect_cap_and_provider_opt_out() {
        let mut config = AgentConfig::default_empty();
        config.agent_settings.build_in_tools.clear();
        let mut agent = Agent::new(config);
        let context = AgentRunContext::default();
        let mut calls: Vec<_> = [
            "read_file",
            "shell_history",
            "web_search",
            "web_extract",
            "read_file",
        ]
        .into_iter()
        .map(|name| call(name, "{}"))
        .collect();
        let results = execute_batch(&agent, &calls, &context);
        assert_eq!(results.len(), MAX_PARALLEL);
        for (res, call) in results.into_iter().zip(&calls) {
            let text = res.unwrap().text;
            assert!(text.contains(&call.function.name) && text.contains("disabled"));
        }
        calls[2] = call("edit_file", "{}");
        assert_eq!(execute_batch(&agent, &calls, &context).len(), 2);
        agent
            .body
            .insert("parallel_tool_calls".into(), json!(false));
        assert_eq!(execute_batch(&agent, &calls, &context).len(), 1);
        let forbidden = call("bash", r#"{"command":"false","independent":true}"#);
        agent.body.clear();
        let results = execute_batch(&agent, &[forbidden.clone(), forbidden], &context);
        assert_eq!(results.len(), 1);
        assert!(results[0].as_ref().unwrap().text.contains("disabled"));
    }

    #[test]
    fn parallel_workers_overlap_and_return_in_input_order() {
        let (tx, rx) = std::sync::mpsc::channel();
        let rx = std::sync::Mutex::new(rx);
        let results = parallel_map(&[1, 2], |&n| {
            if n == 1 {
                rx.lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .map_err(io::Error::other)?;
            } else {
                tx.send(()).map_err(io::Error::other)?;
            }
            Ok(n)
        });
        assert_eq!(
            results.into_iter().collect::<io::Result<Vec<_>>>().unwrap(),
            [1, 2]
        );
    }
}
