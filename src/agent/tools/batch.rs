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

/// Consume a bounded prefix only. Never submit the next batch before the
/// caller commits these results and checks cancellation.
pub(in crate::agent) fn execute_batch(
    agent: &Agent,
    pending: &[ToolCall],
    context: &AgentRunContext,
) -> Vec<io::Result<ToolOutput>> {
    let calls = &pending[..pending.len().min(MAX_PARALLEL)];
    let first = &calls[0];
    if context.cancellation.cancel_if_interrupted() {
        return vec![Err(io::ErrorKind::Interrupted.into())];
    }
    if agent
        .body
        .get("parallel_tool_calls")
        .and_then(|v| v.as_bool())
        != Some(false)
    {
        let reads = calls.iter().take_while(|call| read_only(call)).count();
        if reads > 1 {
            let results = parallel_map(&calls[..reads], |call| {
                registry::execute_tool_call(call, &agent.build_in_tools, &agent.web_search, context)
            });
            return results
                .into_iter()
                .map(|result| match result {
                    Err(err)
                        if err.kind() != io::ErrorKind::Interrupted
                            && !context.cancellation.is_cancelled() =>
                    {
                        Ok(ToolOutput::text(format!("Tool execution failed: {err}")))
                    }
                    other => other,
                })
                .collect();
        }
        if first.function.name == "bash" && agent.build_in_tools.iter().any(|name| name == "bash") {
            let args: Vec<_> = calls.iter().map_while(independent_bash).collect();
            if args.len() > 1 {
                return registry::run_bash_batch(&args, context)
                    .unwrap_or_else(|err| vec![Err(err)]);
            }
        }
    }
    let result = match agent.mcp.execute_tool_call(first) {
        Some(result) => result.map(ToolOutput::text),
        None => {
            registry::execute_tool_call(first, &agent.build_in_tools, &agent.web_search, context)
        }
    };
    vec![result]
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
