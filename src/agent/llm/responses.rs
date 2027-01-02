//! Stateless Responses API for ChatGPT plans. Only a successful terminal
//! event may commit calls to the shared Theseus tool loop.
use crate::agent::{
    messages::{
        ChatMessage, MessageContent, MessageContentPart, ToolCall, ToolFunctionCall,
        TrajectoryMessage,
    },
    streaming::{Delta, FrameMetadata, MAX_RESPONSE_BYTES, StreamCompletion, StreamError},
};
use serde_json::{Value, json};
use std::io;

const NAMESPACE: &str = "theseus";

pub(super) fn request(
    mut fields: serde_json::Map<String, Value>,
    messages: Vec<ChatMessage>,
    tools: Vec<Value>,
) -> io::Result<Value> {
    if fields
        .get("model")
        .and_then(Value::as_str)
        .is_none_or(|m| m.trim().is_empty())
    {
        return Err(io::Error::other("Choose a ChatGPT model via /config"));
    }
    let mut input = Vec::new();
    for message in messages {
        if message.role == "assistant"
            && let Some(items) = message.responses_output
        {
            input.extend(items);
            continue;
        }
        let content = match message.content {
            Some(MessageContent::Text(text)) => Value::String(text),
            Some(MessageContent::Multipart(parts)) => Value::Array(
                parts
                    .into_iter()
                    .map(|part| match part {
                        MessageContentPart::Text { text } => {
                            json!({"type":"input_text","text":text})
                        }
                        MessageContentPart::ImageUrl { image_url } => {
                            json!({"type":"input_image","image_url":image_url.url})
                        }
                    })
                    .collect(),
            ),
            None => Value::Null,
        };
        match message.role.as_str() {
            "tool" => input.push(json!({
                "type":"function_call_output","call_id":message.tool_call_id,"output":content
            })),
            "assistant" => {
                if !content.is_null() {
                    input.push(json!({"role":"assistant","content":content}));
                }
                for call in message.tool_calls.unwrap_or_default() {
                    input.push(json!({
                        "type":"function_call","namespace":NAMESPACE,"name":call.function.name,
                        "call_id":call.id,"arguments":call.function.arguments
                    }));
                }
            }
            "system" => input.push(json!({"role":"developer","content":content})),
            "user" | "developer" => input.push(json!({"role":message.role,"content":content})),
            _ => return Err(io::Error::other("Unsupported role in ChatGPT history")),
        }
    }
    fields.remove("tools");
    if tools.is_empty() {
        fields.remove("tool_choice");
        fields.remove("parallel_tool_calls");
    }
    let mut body = Value::Object(fields);
    body["input"] = Value::Array(input);
    if !tools.is_empty() {
        let functions: Vec<_> = tools
            .into_iter()
            .map(|mut tool| {
                let mut function = tool["function"].take();
                function["type"] = json!("function");
                function["strict"] = json!(false);
                function
            })
            .collect();
        body["tools"] = json!([{"type":"namespace","name":NAMESPACE,"description":"Theseus shell tools","tools":functions}]);
    }
    Ok(body)
}

#[derive(Default)]
pub(super) struct Stream {
    text: String,
    summary: String,
    items: Vec<Value>,
    bytes: usize,
    result: Option<StreamCompletion>,
}

impl Stream {
    pub fn done(&self) -> bool {
        self.result.is_some()
    }

    pub fn push(
        &mut self,
        data: &str,
        observe: impl FnOnce(FrameMetadata),
    ) -> Result<Delta, StreamError> {
        let mut event: Value = serde_json::from_str(data)?;
        let kind = event["type"]
            .as_str()
            .ok_or_else(|| StreamError::protocol("Missing Responses event type"))?;
        let completed = kind == "response.completed";
        observe(FrameMetadata {
            semantic: completed
                || matches!(
                    kind,
                    "response.output_item.added"
                        | "response.output_item.done"
                        | "response.output_text.delta"
                        | "response.refusal.delta"
                        | "response.reasoning_summary_text.delta"
                        | "response.function_call_arguments.delta"
                ),
            finish_reason: None,
            usage_known: completed && event["response"]["usage"].is_object(),
        });
        let mut delta = Delta::default();
        match kind {
            "response.output_text.delta"
            | "response.refusal.delta"
            | "response.reasoning_summary_text.delta" => {
                let text = event["delta"]
                    .as_str()
                    .ok_or_else(|| StreamError::protocol("Invalid Responses text delta"))?;
                self.reserve(text.len())?;
                if kind == "response.reasoning_summary_text.delta" {
                    self.summary.push_str(text);
                    delta.reasoning = text.into();
                } else {
                    self.text.push_str(text);
                    delta.content = text.into();
                }
            }
            "response.output_item.done" => {
                self.reserve(data.len())?;
                self.items.push(event["item"].take());
            }
            "response.failed" | "response.incomplete" | "error" => {
                let error = if kind == "error" {
                    &event
                } else {
                    &event["response"]["error"]
                };
                let code = error["code"]
                    .as_str()
                    .or_else(|| event["response"]["incomplete_details"]["reason"].as_str())
                    .unwrap_or(kind);
                let message = if code == "subscription_sharing_usage_limit_exceeded" {
                    crate::agent::chatgpt::USAGE
                } else {
                    error["message"].as_str().unwrap_or(kind)
                };
                return Err(StreamError::provider(
                    format!("ChatGPT {code}: {message}"),
                    matches!(
                        code,
                        "server_error" | "subscription_sharing_usage_unavailable"
                    ),
                ));
            }
            "response.completed" => self.complete(&mut event["response"], &mut delta)?,
            _ => {}
        }
        Ok(delta)
    }

    fn reserve(&mut self, size: usize) -> Result<(), StreamError> {
        self.bytes += size;
        if self.bytes > MAX_RESPONSE_BYTES {
            return Err(StreamError::protocol("ChatGPT response exceeds size limit"));
        }
        Ok(())
    }

    fn complete(&mut self, response: &mut Value, delta: &mut Delta) -> Result<(), StreamError> {
        if response["status"] != "completed" {
            return Err(StreamError::protocol(
                "ChatGPT did not complete the response",
            ));
        }
        if let Some(output) = response.get_mut("output") {
            let Value::Array(items) = output.take() else {
                return Err(StreamError::protocol("Invalid Responses output"));
            };
            if !items.is_empty() {
                self.items = items;
            }
        }
        let mut calls = Vec::new();
        let mut text = String::new();
        let mut replay = Vec::new();
        for mut item in std::mem::take(&mut self.items) {
            if item["status"].as_str().is_some_and(|s| s != "completed") {
                return Err(StreamError::protocol("Incomplete Responses item"));
            }
            match item["type"].as_str() {
                Some("message") if item["role"] == "assistant" => {
                    for part in item["content"].as_array().into_iter().flatten() {
                        let value = part["text"]
                            .as_str()
                            .or_else(|| part["refusal"].as_str())
                            .ok_or_else(|| StreamError::protocol("Invalid Responses message"))?;
                        text.push_str(value);
                    }
                }
                Some("function_call") => {
                    if item["namespace"].as_str().is_some_and(|ns| ns != NAMESPACE) {
                        return Err(StreamError::protocol("Unknown ChatGPT tool namespace"));
                    }
                    let field = |key: &str| {
                        item[key]
                            .as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| StreamError::protocol("Incomplete ChatGPT tool call"))
                    };
                    calls.push(ToolCall {
                        id: field("call_id")?,
                        kind: "function".into(),
                        function: ToolFunctionCall {
                            name: field("name")?,
                            arguments: field("arguments")?,
                        },
                    });
                }
                Some("reasoning") if !item["encrypted_content"].is_string() => continue,
                Some("reasoning") => {}
                _ => return Err(StreamError::protocol("Unsupported ChatGPT output item")),
            }
            // Server item IDs cannot be looked up with store=false.
            if let Some(obj) = item.as_object_mut() {
                obj.remove("id");
            }
            replay.push(item);
        }
        if !text.is_empty() {
            delta.content = text
                .strip_prefix(&self.text)
                .ok_or_else(|| StreamError::protocol("Conflicting ChatGPT text"))?
                .into();
            self.text = text;
        } else if !self.text.is_empty() {
            replay.insert(0, json!({"role":"assistant","content":self.text}));
        }
        let finish_reason = if calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        }
        .into();
        let message = ChatMessage {
            role: "assistant".into(),
            content: (!self.text.is_empty())
                .then(|| MessageContent::Text(std::mem::take(&mut self.text))),
            reasoning: (!self.summary.is_empty()).then(|| std::mem::take(&mut self.summary)),
            reasoning_details: None,
            responses_output: Some(replay),
            tool_calls: (!calls.is_empty()).then_some(calls),
            tool_call_id: None,
        };
        let u = &response["usage"];
        let usage = if u.is_object() {
            Some(serde_json::from_value(json!({
                "prompt_tokens": u["input_tokens"],
                "completion_tokens": u["output_tokens"],
                "total_tokens": u["total_tokens"],
                "prompt_tokens_details": u["input_tokens_details"],
                "completion_tokens_details": u["output_tokens_details"]
            }))?)
        } else {
            None
        };
        let trajectory = TrajectoryMessage::with_usage(message, usage);
        super::validate_trajectory_message(&trajectory)
            .map_err(|e| StreamError::protocol(e.to_string()))?;
        self.result = Some(StreamCompletion {
            trajectory,
            finish_reason,
            truncated: false,
        });
        Ok(())
    }

    pub fn finish(self) -> Result<StreamCompletion, StreamError> {
        self.result.ok_or_else(|| {
            StreamError::provider("ChatGPT stream ended before response.completed", true)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chatgpt_calls_require_completed_response_valid_arguments_and_unique_ids() {
        let call = json!({"type":"function_call","namespace":"theseus","name":"bash","arguments":"{}","call_id":"one"});
        let mut stream = Stream::default();
        let mut semantic = false;
        stream
            .push(
                &json!({"type":"response.output_item.done","item":call}).to_string(),
                |m| semantic = m.semantic,
            )
            .unwrap();
        assert!(semantic);
        assert!(stream.finish().is_err());
        for event in [
            json!({"type":"response.incomplete","response":{"output":[call]}}),
            json!({"type":"response.failed","response":{"output":[call]}}),
            json!({"type":"response.completed","response":{"status":"completed","output":[call,call]}}),
            json!({"type":"response.completed","response":{"status":"completed","output":[{"type":"function_call","name":"bash","call_id":"one","arguments":"{"}]}}),
            json!({"type":"response.completed","response":{"status":"completed","output":[{"type":"function_call","name":"bash","call_id":"one","arguments":"[]"}]}}),
        ] {
            let mut stream = Stream::default();
            assert!(stream.push(&event.to_string(), |_| {}).is_err());
            assert!(!stream.done());
        }
    }

    #[test]
    fn chatgpt_stream_commits_text_once_and_preserves_stateless_history() {
        let mut stream = Stream::default();
        let push =
            |stream: &mut Stream, event: Value| stream.push(&event.to_string(), |_| {}).unwrap();
        let msg = json!({"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"hi!"}]});
        let reasoning = json!({"type":"reasoning","encrypted_content":"opaque","summary":[]});
        let call = json!({"type":"function_call","namespace":"theseus","call_id":"c","name":"read_file","arguments":"{}"});
        assert_eq!(
            push(
                &mut stream,
                json!({"type":"response.output_text.delta","delta":"hi"})
            )
            .content,
            "hi"
        );
        push(
            &mut stream,
            json!({"type":"response.output_item.done","item":msg}),
        );
        let end = push(
            &mut stream,
            json!({"type":"response.completed","response":{"status":"completed","output":[reasoning,msg,call],"usage":{"input_tokens":11,"output_tokens":4,"output_tokens_details":{"reasoning_tokens":2}}}}),
        );
        assert_eq!(end.content, "!");
        let result = stream.finish().unwrap();
        assert_eq!(result.finish_reason, "tool_calls");
        assert_eq!(result.trajectory.usage().unwrap().prompt_tokens, Some(11));
        let restored: TrajectoryMessage =
            serde_json::from_value(serde_json::to_value(&result.trajectory).unwrap()).unwrap();
        let body = request(
            serde_json::Map::from_iter([("model".into(), json!("model"))]),
            vec![
                ChatMessage::system("sys"),
                restored.message().unwrap().clone(),
                ChatMessage::tool_multimodal("c", "result", "data:image/png;base64,A"),
            ],
            vec![],
        )
        .unwrap();
        assert_eq!(body["input"][0]["role"], "developer");
        assert_eq!(body["input"][1], reasoning);
        assert_eq!(body["input"][2], msg);
        assert_eq!(body["input"][3], call);
        assert_eq!(body["input"][4]["call_id"], "c");
        assert_eq!(body["input"][4]["output"][1]["type"], "input_image");
        assert!(body.get("tools").is_none());
    }
}
