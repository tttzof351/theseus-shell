use std::io;

use serde_json::json;

use crate::common::terminal_output;

use super::super::{config::WebSearchSettings, core::AgentRunContext, messages::ToolCall};
use super::{
    AgentTool, ToolOutput, args::parse_arguments, bash::BashTool, edit_file::EditFileTool,
    read_file::ReadFileTool, write_file::WriteFileTool,
};

pub(super) fn tool_names() -> Vec<&'static str> {
    tools(false).iter().map(|tool| tool.name()).collect()
}

fn tools(image_input: bool) -> Vec<Box<dyn AgentTool>> {
    vec![
        Box::new(ReadFileTool::new(image_input)),
        Box::new(WriteFileTool),
        Box::new(EditFileTool),
        Box::new(BashTool),
        Box::new(super::shell_history::ShellHistoryTool),
    ]
}

// Local tools use the existing allowlist. Both web tools are opt-in via the
// Tavily key, including in old configurations with an explicit local tool list.
pub(super) fn enabled_tools<'a>(
    local: &[String],
    image_input: bool,
    web: &'a WebSearchSettings,
) -> Vec<Box<dyn AgentTool + 'a>> {
    let mut enabled: Vec<Box<dyn AgentTool + 'a>> = tools(image_input);
    enabled.retain(|tool| local.iter().any(|name| name == tool.name()));
    if let Some(key) = web.api_key() {
        enabled.push(Box::new(super::web::WebTool::Search(key)));
        enabled.push(Box::new(super::web::WebTool::Extract(key)));
    }
    enabled
}

pub(super) fn execute_tool_call(
    tool_call: &ToolCall,
    local: &[String],
    web: &WebSearchSettings,
    context: &AgentRunContext,
) -> io::Result<ToolOutput> {
    match parse_arguments(&tool_call.function.arguments) {
        Ok(arguments) => execute_tool(&tool_call.function.name, local, web, &arguments, context),
        Err(err) => Ok(ToolOutput::text(format!("Tool arguments error: {err}"))),
    }
}

fn execute_tool(
    name: &str,
    local: &[String],
    web: &WebSearchSettings,
    arguments: &serde_json::Value,
    context: &AgentRunContext,
) -> io::Result<ToolOutput> {
    if context.cancellation.cancel_if_interrupted() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "interrupted by user",
        ));
    }

    let tools = enabled_tools(local, context.image_input.is_some(), web);
    let Some(tool) = tools.iter().find(|tool| tool.name() == name) else {
        return Ok(ToolOutput::text(format!(
            "Tool `{name}` failed: tool `{name}` is disabled"
        )));
    };

    log_start(name, arguments, context);
    // Only defer the preview for a file advertised in this turn's catalog.
    let skill = if name == "read_file" && !context.skill_paths.is_empty() {
        super::paths::expanded_path_arg_with_home(
            arguments,
            "path",
            None,
            context.working_dir.as_deref(),
        )
        .ok()
        .and_then(|path| path.canonicalize().ok())
        .and_then(|path| context.skill_paths.get(&path))
    } else {
        None
    };
    if skill.is_none() {
        log_tool_call(&**tool, arguments, context)?;
    }

    let mut result = tool.execute(arguments, context);

    if let Some(skill) = skill
        && !context.cancellation.cancel_if_interrupted()
    {
        if let Ok(output) = &mut result
            && output.read_content
        {
            output.skill_read = Some(skill.clone());
        } else {
            log_tool_call(&**tool, arguments, context)?;
        }
    }
    finish(name, result, context)
}

fn log_start(name: &str, arguments: &serde_json::Value, context: &AgentRunContext) {
    if let Some(logger) = &context.logger {
        let _ = logger.event(
            "info",
            "tool_call_start",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        );
    }
}

pub(super) fn run_bash_batch(
    args: &[serde_json::Value],
    context: &AgentRunContext,
) -> io::Result<Vec<io::Result<ToolOutput>>> {
    let commands = args
        .iter()
        .map(|arg| super::args::string_arg(arg, "command"))
        .collect::<io::Result<Vec<_>>>()?;
    for arg in args {
        log_start("bash", arg, context);
    }
    let results = match super::bash::run_parallel(&commands, context) {
        Ok(results) => results,
        Err(error) => commands
            .iter()
            .map(|_| Err(io::Error::new(error.kind(), error.to_string())))
            .collect(),
    };
    Ok(results
        .into_iter()
        .map(|result| finish("bash", result, context))
        .collect())
}

fn finish(
    name: &str,
    result: io::Result<ToolOutput>,
    context: &AgentRunContext,
) -> io::Result<ToolOutput> {
    if context.cancellation.cancel_if_interrupted() {
        if let Some(logger) = &context.logger {
            let _ = logger.event(
                "info",
                "tool_call_interrupted",
                json!({
                    "name": name,
                }),
            );
        }
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "interrupted by user",
        ));
    }

    let output = match result {
        Ok(output) => {
            if let Some(logger) = &context.logger {
                let _ = logger.event(
                    "info",
                    "tool_call_ok",
                    json!({
                        "name": name,
                    }),
                );
            }
            output
        }
        Err(err) => {
            if let Some(logger) = &context.logger {
                let _ = logger.event(
                    "error",
                    "tool_call_failed",
                    json!({
                        "name": name,
                        "error": err.to_string(),
                    }),
                );
            }
            ToolOutput::text(format!("Tool `{name}` failed: {err}"))
        }
    };

    Ok(output)
}

fn log_tool_call(
    tool: &dyn AgentTool,
    arguments: &serde_json::Value,
    context: &AgentRunContext,
) -> io::Result<()> {
    if tool.name() == "bash" {
        return Ok(());
    }

    let header = tool.display(arguments, context);
    let preview = tool.preview(arguments, context);
    if let Some(output) = &context.output {
        use crate::common::events::BlockKind;
        output.message(BlockKind::ToolPreview, &header)?;
        if let Some(preview) = preview {
            // The blank separator above the diff is outside its preview budget.
            let limit = context.tool_output_lines.map(|n| n.saturating_add(1));
            output.message(BlockKind::ToolOutput(limit), &format!("\n{preview}"))?;
        }
        return Ok(());
    }

    terminal_output::with_stdout(|stdout| {
        use std::io::Write;

        writeln!(stdout, "{header}")?;
        if let Some(preview) = preview {
            writeln!(stdout, "\n{preview}")?;
        }
        stdout.flush()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::messages::{ToolCall, ToolFunctionCall};

    #[test]
    fn web_tools_cannot_run_without_a_key_even_if_requested_by_name() {
        for name in ["web_search", "web_extract"] {
            let call = ToolCall {
                id: "call".into(),
                kind: "function".into(),
                function: ToolFunctionCall {
                    name: name.into(),
                    arguments: "{}".into(),
                },
            };
            let output = execute_tool_call(
                &call,
                &[name.into()],
                &WebSearchSettings::default(),
                &AgentRunContext::default(),
            )
            .unwrap();
            assert!(output.text.contains("disabled"));
        }
    }

    #[test]
    fn skill_preview_requires_nonempty_file_data_and_an_enabled_read() {
        use crate::common::{
            cancellation::CancellationEvent,
            events::{BlockKind, EventSink, OutputEvent},
        };
        let path = std::env::temp_dir().join(format!("theseus-skill-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, "a".repeat(500)).unwrap();
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut ctx = AgentRunContext {
            output: Some(sink),
            skill_paths: [(path.canonicalize().unwrap(), "test".to_string())].into(),
            ..Default::default()
        };
        let read = |ctx: &AgentRunContext, start| {
            execute_tool(
                "read_file",
                &["read_file".into()],
                &WebSearchSettings::default(),
                &json!({"path":path,"start_line":start}),
                ctx,
            )
            .unwrap()
        };
        assert_eq!(read(&ctx, 1).skill_read.as_deref(), Some("test"));
        assert!(events.try_recv().is_err());
        assert!(read(&ctx, 10).skill_read.is_none());
        ctx.max_tool_output_bytes = 16;
        assert!(read(&ctx, 1).skill_read.is_none());
        assert_eq!(
            events
                .try_iter()
                .filter(|e| matches!(
                    e.event,
                    OutputEvent::BlockStarted {
                        kind: BlockKind::ToolPreview,
                        ..
                    }
                ))
                .count(),
            2
        );
        ctx.cancellation.cancel();
        assert_eq!(
            execute_tool(
                "read_file",
                &["read_file".into()],
                &WebSearchSettings::default(),
                &json!({"path":path}),
                &ctx
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::Interrupted
        );
        assert!(events.try_recv().is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn disabled_tool_call_is_not_executed() {
        let tool_call = ToolCall {
            id: "call_1".to_string(),
            kind: "function".to_string(),
            function: ToolFunctionCall {
                name: "bash".to_string(),
                arguments: r#"{"command":"false"}"#.to_string(),
            },
        };

        let output = execute_tool_call(
            &tool_call,
            &["read_file".to_string()],
            &WebSearchSettings::default(),
            &AgentRunContext::default(),
        )
        .unwrap();

        assert_eq!(output.text, "Tool `bash` failed: tool `bash` is disabled");
        assert!(output.attachments.is_empty());
    }
}
