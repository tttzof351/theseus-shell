use std::{io, path::PathBuf};

use serde_json::Value;

use super::{
    config::{ImageInputSettings, WebSearchSettings},
    core::AgentRunContext,
    messages::ToolCall,
};

mod args;
mod bash;
mod batch;
mod diff;
mod edit_file;
mod paths;
mod read_file;
mod registry;
mod shell_history;
mod web;
mod write_file;

pub(super) use batch::Batch;

const DEFAULT_READ_FILE_START_LINE: usize = 1;
const DEFAULT_READ_FILE_END_LINE: usize = 200;

/// Count complete lines across chunks. Only signal truncation when more data arrives.
fn preview_prefix<'a>(bytes: &'a [u8], remaining_lines: &mut Option<usize>) -> &'a [u8] {
    let Some(left) = remaining_lines else {
        return bytes;
    };
    if *left == 0 {
        return &[];
    }
    for (i, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            *left -= 1;
            if *left == 0 {
                return &bytes[..=i];
            }
        }
    }
    bytes
}

trait AgentTool {
    fn name(&self) -> &'static str;

    fn schema(&self) -> Value;

    fn display(&self, _arguments: &Value, _context: &AgentRunContext) -> String {
        format_tool_call_name(self.name())
    }

    fn preview(&self, _arguments: &Value, _context: &AgentRunContext) -> Option<String> {
        None
    }

    fn execute(&self, arguments: &Value, context: &AgentRunContext) -> io::Result<ToolOutput>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ToolOutput {
    pub(super) text: String,
    // Keep job handles intact even when the configured output budget is tiny.
    pub(super) header_bytes: usize,
    pub(super) exit_code: Option<i32>,
    pub(super) read_content: bool,
    pub(super) skill_read: Option<String>,
    pub(super) attachments: Vec<ToolAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ToolAttachment {
    Image {
        path: PathBuf,
        mime_type: String,
        width: u32,
        height: u32,
        data_url: String,
    },
}

impl ToolOutput {
    pub(super) fn receipt(header: String, preview: &str) -> Self {
        Self {
            header_bytes: header.len(),
            ..Self::text(header + preview)
        }
    }

    pub(super) fn take_image(&mut self) -> Option<String> {
        self.attachments
            .pop()
            .map(|ToolAttachment::Image { data_url, .. }| data_url)
    }

    pub(super) fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            header_bytes: 0,
            exit_code: None,
            attachments: Vec::new(),
            read_content: false,
            skill_read: None,
        }
    }
}

pub(super) fn built_in_tool_names() -> Vec<String> {
    registry::tool_names()
        .into_iter()
        .map(str::to_string)
        .collect()
}

pub(super) fn tool_schemas(
    enabled_tools: &[String],
    image_input: &ImageInputSettings,
    web: &WebSearchSettings,
) -> Vec<Value> {
    registry::enabled_tools(enabled_tools, image_input, web)
        .iter()
        .map(|tool| tool.schema())
        .collect()
}

pub(super) fn format_tool_call_name(name: &str) -> String {
    format!("• {}", crate::input::colorize_tag("bold", name))
}

// Only advertised when this session owns a job. Waiting grants no new
// execution capability, including for configurations with a custom allowlist.
pub(super) fn wait_schema() -> Value {
    serde_json::json!({"type":"function","function":{
        "name":"wait",
        "description":"Wait for a running job to finish, not for server readiness. Answer any follow-up first. User input can return running again with the same job_id. Foreground results arrive automatically if you finish your reply without waiting. Never rerun the command. Background services do not notify automatically.",
        "parameters":{"type":"object","properties":{"job_id":{"type":"string"}},"required":["job_id"],"additionalProperties":false}
    }})
}
