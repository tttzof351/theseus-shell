pub(crate) mod background;
pub(crate) mod chatgpt;
mod compact;
mod completion_output;
pub(crate) mod config;
mod core;
mod inbox;
mod jobs;
mod llm;
mod loops;
mod mcp;
mod messages;
mod reminder;
pub(crate) mod skills;
mod spinner;
mod status;
mod streaming;
#[cfg(test)]
mod test_http;
mod tools;
pub(crate) mod worker;

pub use crate::common::shell_history::HistorySettings;
pub(crate) use compact::CompactOutcome;
pub use config::{AgentConfig, ConfigInit, McpServerConfig, McpTransport, SkillsSettings};
pub use core::{Agent, AgentRunContext, ShellCommandContext};
