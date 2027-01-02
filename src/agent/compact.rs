use std::io;

use serde_json::json;

use super::{
    Agent,
    core::initial_trajectory,
    messages::{ChatMessage, TrajectoryMessage},
    reminder::Reminder,
};
use crate::common::{
    cancellation::CancellationEvent,
    text::{TruncatePosition, truncate_utf8_to_bytes},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactResult {
    pub before_messages: usize,
    pub after_messages: usize,
    pub compact_trim_retries: usize,
    pub recent_user_messages: usize,
    pub previous_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompactOutcome {
    Compacted(CompactResult),
    AlreadyMinimal,
    MissingAuthorization,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompactionSummaryResult {
    summary: String,
    trim_retries: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RemovedCompactItem {
    role: String,
    had_tool_calls: bool,
    had_tool_call_id: bool,
}

impl Agent {
    #[cfg(test)]
    pub(crate) fn compact_context(&mut self) -> io::Result<CompactOutcome> {
        self.compact_context_cancellable(&CancellationEvent::new())
    }

    pub(crate) fn compact_context_cancellable(
        &mut self,
        cancellation: &CancellationEvent,
    ) -> io::Result<CompactOutcome> {
        if self.chat_message_count() <= 2 {
            return Ok(CompactOutcome::AlreadyMinimal);
        }

        if !self.has_authorization() {
            return Ok(CompactOutcome::MissingAuthorization);
        }

        self.compact_history(cancellation, self.trajectory.len(), false)
            .map(CompactOutcome::Compacted)
    }

    // Only summarize committed history. New questions and notifications that
    // have not received a response must survive even a zero recent-user budget.
    pub(super) fn compact_history(
        &mut self,
        cancellation: &CancellationEvent,
        end: usize,
        automatic: bool,
    ) -> io::Result<CompactResult> {
        if automatic {
            super::skills::notice(self.output.as_ref(), "Compacting agent context…")?;
        }
        let before_messages = self.trajectory.len();
        let previous_session = self
            .logger
            .as_ref()
            .and_then(|logger| logger.id())
            .map(str::to_owned);
        self.log_event(
            "info",
            "agent_compact_start",
            json!({
                "automatic": automatic,
                "messages_before": before_messages,
                "context_tokens": self.latest_context_tokens(),
                "max_context_tokens": self.max_context_tokens,
                "compact_token_overdraft": self.compact_token_overdraft,
                "compact_recent_user_messages_max_bytes": self.compact_recent_user_messages_max_bytes,
                "compact_trim_retry_limit": self.compact_trim_retry_limit,
                "compact_context_token_limit": self.compact_context_token_limit(),
                "session_id": previous_session,
            }),
        );

        let history = &self.trajectory[..end];
        let summary_result = self.request_compaction_summary(history, cancellation)?;
        let recent_user_messages =
            collect_recent_user_messages(history, self.compact_recent_user_messages_max_bytes);
        if cancellation.cancel_if_interrupted() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "interrupted by user",
            ));
        }
        // Reserve storage before replacing the context. A failed open must
        // leave both the previous messages and their append offset intact.
        let next_logger = self
            .logger
            .as_ref()
            .map(|logger| logger.next_session())
            .transpose()?;
        let mut next = compacted_trajectory(
            self.model_name(),
            self.system_prompt.clone(),
            recent_user_messages,
            &summary_result.summary,
        );
        let recent_user_messages = next.len().saturating_sub(3);
        if !automatic {
            self.skills.reset();
        }
        self.skills.carry_over(history, &mut next);
        if automatic {
            // A continuation after tool calls has no new shell reminder.
            let shell = |entry: &TrajectoryMessage| {
                matches!(
                    entry.reminder(),
                    Some(Reminder::WorkingDirectory { .. } | Reminder::ShellCommand { .. })
                )
            };
            if !self.trajectory[end..].iter().any(shell)
                && let Some(entry) = history.iter().rev().find(|m| shell(m))
            {
                next.push(entry.clone());
            }
        }
        next.extend(self.trajectory.drain(end..));
        self.trajectory = next;
        if let Some(logger) = next_logger {
            self.set_logger(logger);
        }
        let after_messages = self.trajectory.len();

        self.log_event(
            "info",
            "agent_compact_finish",
            json!({
                "automatic": automatic,
                "previous_session": previous_session,
                "new_session": self.logger.as_ref().and_then(|logger| logger.id()),
                "messages_before": before_messages,
                "messages_after": after_messages,
                "compact_trim_retries": summary_result.trim_retries,
                "recent_user_messages": recent_user_messages,
            }),
        );
        Ok(CompactResult {
            before_messages,
            after_messages,
            compact_trim_retries: summary_result.trim_retries,
            recent_user_messages,
            previous_session,
        })
    }

    fn request_compaction_summary(
        &self,
        history: &[TrajectoryMessage],
        cancellation: &CancellationEvent,
    ) -> io::Result<CompactionSummaryResult> {
        let mut messages = history
            .iter()
            .filter_map(|entry| match entry.reminder() {
                // A delayed result belongs to the conversation, just like a direct tool reply.
                Some(r @ super::reminder::Reminder::ToolCompleted { .. }) => Some(r.message(false)),
                _ => entry.message().cloned(),
            })
            .collect::<Vec<_>>();
        messages.push(ChatMessage::user(self.compact_prompt.clone()));
        let mut trim_retries = 0;

        let message = loop {
            match self.request_completion_for_messages(
                messages.clone(),
                false,
                "compact",
                cancellation,
            ) {
                Ok(message) => break message.trajectory,
                Err(err)
                    if is_context_window_error(&err)
                        && super::llm::allows_context_trim(&err)
                        && trim_retries < self.compact_trim_retry_limit =>
                {
                    let Some(removed) = remove_oldest_compact_history_item(&mut messages) else {
                        return Err(err);
                    };
                    trim_retries += 1;
                    self.log_event(
                        "warn",
                        "agent_compact_trim_retry",
                        json!({
                            "retry": trim_retries,
                            "remaining_messages": messages.len(),
                            "removed_role": removed.role,
                            "removed_had_tool_calls": removed.had_tool_calls,
                            "removed_had_tool_call_id": removed.had_tool_call_id,
                            "error": err.to_string(),
                        }),
                    );
                }
                Err(err) => return Err(err),
            }
        };
        let Some(message) = message.message() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "compaction summary did not contain a chat message",
            ));
        };
        if message
            .tool_calls
            .as_ref()
            .is_some_and(|tool_calls| !tool_calls.is_empty())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "compaction summary must not call tools",
            ));
        }

        let summary = message.content_text().unwrap_or_default();
        let summary = summary.trim();
        if summary.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "compaction summary is empty",
            ));
        }

        Ok(CompactionSummaryResult {
            summary: summary.to_string(),
            trim_retries,
        })
    }
}

fn compaction_bridge(summary: &str) -> String {
    format!(
        "<context_compaction>\nAnother language model started to solve this task and produced a summary.\nUse this summary to continue the work, preserve already-made decisions, and avoid duplicating completed work.\n\n{summary}\n</context_compaction>"
    )
}

fn compacted_trajectory(
    model: Option<String>,
    system_prompt: String,
    recent_user_messages: Vec<ChatMessage>,
    summary: &str,
) -> Vec<TrajectoryMessage> {
    let mut trajectory = initial_trajectory(model, system_prompt);
    trajectory.reserve(recent_user_messages.len() + 1);
    trajectory.extend(recent_user_messages.into_iter().map(TrajectoryMessage::new));
    trajectory.push(TrajectoryMessage::new(ChatMessage::user(
        compaction_bridge(summary),
    )));
    trajectory
}

fn collect_recent_user_messages(
    trajectory: &[TrajectoryMessage],
    max_bytes: usize,
) -> Vec<ChatMessage> {
    let mut selected = Vec::new();
    let mut used = 0usize;

    for entry in trajectory.iter().rev() {
        let Some(message) = entry.message() else {
            continue;
        };
        if message.role != "user" {
            continue;
        }
        let Some(text) = compact_user_message_text(message) else {
            continue;
        };
        if is_compaction_bridge(&text) {
            continue;
        }

        let remaining = max_bytes.saturating_sub(used);
        if text.len() <= remaining {
            used += text.len();
            selected.push(ChatMessage::user(text));
        } else if selected.is_empty() && remaining > 0 {
            selected.push(ChatMessage::user(truncate_utf8_to_bytes(
                &text,
                remaining,
                TruncatePosition::Start,
            )));
            break;
        }

        if used >= max_bytes {
            break;
        }
    }

    selected.reverse();
    selected
}

fn compact_user_message_text(message: &ChatMessage) -> Option<String> {
    let text = message.content_text()?;
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.to_string())
}

fn is_compaction_bridge(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("<context_compaction>")
        || text.contains("Previous conversation was compacted")
        || text.starts_with("Another language model started")
}

fn remove_oldest_compact_history_item(
    messages: &mut Vec<ChatMessage>,
) -> Option<RemovedCompactItem> {
    let start = if messages
        .first()
        .is_some_and(|message| message.role == "system")
    {
        1
    } else {
        0
    };
    if start >= messages.len().saturating_sub(1) {
        return None;
    }

    let removed = messages.remove(start);
    // Providers reject orphaned tool replies, including parallel batches.
    let had_tool_calls = removed
        .tool_calls
        .as_ref()
        .is_some_and(|calls| !calls.is_empty());
    if had_tool_calls {
        let replies = messages[start..]
            .iter()
            .take_while(|m| m.role == "tool")
            .count();
        messages.drain(start..start + replies);
    }
    Some(RemovedCompactItem {
        role: removed.role,
        had_tool_calls,
        had_tool_call_id: removed.tool_call_id.is_some(),
    })
}

pub(super) fn is_context_window_error(err: &io::Error) -> bool {
    let text = err.to_string().to_ascii_lowercase();
    text.contains("context_length_exceeded")
        || text.contains("context length exceeded")
        || text.contains("context window is full")
        || text.contains("too many tokens")
        || text.contains("maximum context length")
        || (text.contains("context window")
            && (text.contains("exceed") || text.contains("too long")))
        || text.contains("request too large")
        || text.contains("input is too long")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        AgentConfig,
        messages::{ImageUrlContent, MessageContent, MessageContentPart},
    };

    #[test]
    fn bridge_wraps_summary() {
        assert_eq!(
            compaction_bridge("done"),
            "<context_compaction>\nAnother language model started to solve this task and produced a summary.\nUse this summary to continue the work, preserve already-made decisions, and avoid duplicating completed work.\n\ndone\n</context_compaction>"
        );
    }

    #[test]
    fn collects_recent_user_messages_in_chronological_order() {
        let trajectory = vec![
            TrajectoryMessage::new(ChatMessage::system("system")),
            TrajectoryMessage::new(ChatMessage::user("first")),
            TrajectoryMessage::new(ChatMessage {
                role: "assistant".to_string(),
                content: Some(MessageContent::Text("answer".to_string())),
                reasoning: None,
                responses_output: None,
                reasoning_details: None,
                tool_calls: None,
                tool_call_id: None,
            }),
            TrajectoryMessage::new(ChatMessage::user("second")),
        ];

        let messages = collect_recent_user_messages(&trajectory, 1024);

        let texts = messages
            .iter()
            .map(|message| message.content_text().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(texts, ["first", "second"]);
    }

    #[test]
    fn recent_user_messages_skip_compaction_bridge_and_strip_images() {
        let trajectory = vec![
            TrajectoryMessage::new(ChatMessage::system("system")),
            TrajectoryMessage::new(ChatMessage::user(compaction_bridge("old"))),
            TrajectoryMessage::new(ChatMessage {
                role: "user".to_string(),
                content: Some(MessageContent::Multipart(vec![
                    MessageContentPart::Text {
                        text: "look at this".to_string(),
                    },
                    MessageContentPart::ImageUrl {
                        image_url: ImageUrlContent {
                            url: "data:image/jpeg;base64,abc".to_string(),
                        },
                    },
                ])),
                reasoning: None,
                responses_output: None,
                reasoning_details: None,
                tool_calls: None,
                tool_call_id: None,
            }),
        ];

        let messages = collect_recent_user_messages(&trajectory, 1024);

        assert_eq!(messages.len(), 1);
        let text = messages[0].content_text().unwrap();
        assert_eq!(text, "look at this");
        assert!(!text.contains("data:image/"));
    }

    #[test]
    fn recent_user_messages_truncate_huge_latest_message_tail() {
        let trajectory = vec![
            TrajectoryMessage::new(ChatMessage::system("system")),
            TrajectoryMessage::new(ChatMessage::user("0123456789")),
        ];

        let messages = collect_recent_user_messages(&trajectory, 4);

        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].content_text().as_deref(),
            Some("[truncated 6 bytes]\n6789")
        );
    }

    #[test]
    fn compacted_trajectory_keeps_system_recent_users_and_summary() {
        let trajectory = compacted_trajectory(
            Some("test/model".to_string()),
            "system".to_string(),
            vec![ChatMessage::user("latest")],
            "summary",
        );

        assert_eq!(trajectory.len(), 4);
        assert!(matches!(trajectory[0], TrajectoryMessage::Config { .. }));
        assert_eq!(trajectory[1].message().unwrap().role, "system");
        assert_eq!(trajectory[2].message().unwrap().role, "user");
        assert_eq!(
            trajectory[2].message().unwrap().content_text().as_deref(),
            Some("latest")
        );
        assert!(
            trajectory[3]
                .message()
                .unwrap()
                .content_text()
                .unwrap()
                .contains("summary")
        );
    }

    #[test]
    fn removes_oldest_item_after_system_without_removing_prompt() {
        let mut messages = vec![
            ChatMessage::system("system"),
            ChatMessage::user("old user"),
            ChatMessage {
                role: "assistant".to_string(),
                content: Some(MessageContent::Text("assistant".to_string())),
                reasoning: None,
                responses_output: None,
                reasoning_details: None,
                tool_calls: None,
                tool_call_id: None,
            },
            ChatMessage::user("compact prompt"),
        ];

        let removed = remove_oldest_compact_history_item(&mut messages).unwrap();

        assert_eq!(removed.role, "user");
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].role, "system");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(
            messages[2].content_text().as_deref(),
            Some("compact prompt")
        );
    }

    #[test]
    fn compact_trim_keeps_parallel_tool_calls_and_replies_together() {
        let calls = ["a", "b"].map(|id| json!({"id":id,"type":"function","function":{"name":"read_file","arguments":"{}"}}));
        let mut messages = vec![
            ChatMessage::system("system"),
            serde_json::from_value(json!({"role":"assistant","tool_calls":calls})).unwrap(),
            ChatMessage::tool("a", "one"),
            ChatMessage::tool("b", "two"),
            ChatMessage::user("keep"),
            ChatMessage::user("compact prompt"),
        ];
        assert!(
            remove_oldest_compact_history_item(&mut messages)
                .unwrap()
                .had_tool_calls
        );
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].content_text().as_deref(), Some("keep"));
    }

    #[test]
    fn removes_oldest_item_without_system() {
        let mut messages = vec![
            ChatMessage::user("old"),
            ChatMessage::user("compact prompt"),
        ];

        let removed = remove_oldest_compact_history_item(&mut messages).unwrap();

        assert_eq!(removed.role, "user");
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].content_text().as_deref(),
            Some("compact prompt")
        );
    }

    #[test]
    fn does_not_remove_when_only_system_and_prompt_remain() {
        let mut messages = vec![ChatMessage::system("system"), ChatMessage::user("prompt")];

        assert!(remove_oldest_compact_history_item(&mut messages).is_none());
        assert_eq!(messages.len(), 2);
    }

    #[test]
    fn detects_context_window_errors() {
        assert!(is_context_window_error(&io::Error::other(
            "maximum context length exceeded"
        )));
        assert!(is_context_window_error(&io::Error::other(
            "request too large"
        )));
        assert!(!is_context_window_error(&io::Error::other(
            "invalid context parameter"
        )));
        assert!(!is_context_window_error(&io::Error::other(
            "provider returned 502"
        )));
    }

    #[test]
    fn reports_already_minimal_context() {
        let mut config = AgentConfig::default_empty();
        config
            .llm_request_settings
            .openrouter
            .as_mut()
            .unwrap()
            .header
            .insert("Authorization".to_string(), "Bearer secret".to_string());
        let mut agent = Agent::new(config);

        let outcome = agent.compact_context().unwrap();

        assert_eq!(outcome, CompactOutcome::AlreadyMinimal);
        assert_eq!(agent.trajectory.len(), 2);
    }

    #[test]
    fn reports_missing_authorization_without_mutating_context() {
        let mut agent = Agent::new(AgentConfig::default_empty());
        agent.push_message(ChatMessage::user("hello"));
        agent.push_message(ChatMessage::user("world"));

        let outcome = agent.compact_context().unwrap();

        assert_eq!(outcome, CompactOutcome::MissingAuthorization);
        assert_eq!(agent.trajectory.len(), 4);
    }
}
