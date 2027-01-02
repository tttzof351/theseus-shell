use super::*;
use crate::{
    agent::{AgentConfig, completion_output::Presentation, messages::ChatMessage},
    common::{
        cancellation::CancellationEvent,
        events::{EventSink, OutputEvent},
    },
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::Instant,
};

const TIMEOUT: Duration = Duration::from_secs(3);
const SSE_HEADERS: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n";
fn delta(content: &str) -> String {
    format!(
        "data: {}\n\n",
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":content}}]})
    )
}
fn done() -> &'static str {
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
}

fn server(
    count: usize,
    mut respond: impl FnMut(usize, &mut TcpStream, Value) + Send + 'static,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/chat", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        for attempt in 0..count {
            let deadline = Instant::now() + TIMEOUT;
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "request {attempt} did not arrive"
                        );
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            stream.set_write_timeout(Some(TIMEOUT)).unwrap();
            let request = super::tests::read_http_json_request(&mut stream);
            respond(attempt, &mut stream, request);
        }
    });
    (url, worker)
}
fn agent(url: String) -> Agent {
    let mut config = AgentConfig::default_empty();
    config.skills.enabled = false;
    config.llm_request_settings.provider = crate::agent::config::Provider::Custom;
    let custom = config.llm_request_settings.custom.as_mut().unwrap();
    custom.base_url = url;
    custom.retries = 1;
    custom.body.insert("stream".into(), json!(true));
    Agent::new(config)
}
fn assert_closed(stream: &mut TcpStream) {
    match stream.read(&mut [0; 1]) {
        Ok(0) => {}
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ) => {}
        other => panic!("HTTP connection survived completion/cancel: {other:?}"),
    }
}

#[test]
fn auto_compact_waits_for_next_prompt_and_keeps_it_out_of_the_summary() {
    let (url, server) = server(3, |attempt, stream, request| {
        let messages = request["messages"].to_string();
        let answer = match attempt {
            0 => "FIRST_REPLY",
            1 => {
                assert!(request.get("tools").is_none());
                assert!(messages.contains("FIRST_REPLY"));
                assert!(!messages.contains("SECOND_QUERY"));
                "PRIVATE_SUMMARY"
            }
            _ => {
                assert!(!messages.contains("FIRST_REPLY"));
                assert!(messages.contains("PRIVATE_SUMMARY"));
                assert_eq!(messages.matches("SECOND_QUERY").count(), 1);
                assert_eq!(messages.matches("<working_dir>").count(), 1);
                "SECOND_REPLY"
            }
        };
        stream.write_all(SSE_HEADERS).unwrap();
        stream.write_all(delta(answer).as_bytes()).unwrap();
        if attempt == 0 {
            stream
                .write_all(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100}}\n\n")
                .unwrap();
        }
        stream.write_all(done().as_bytes()).unwrap();
        assert_closed(stream);
    });
    let mut agent = agent(url);
    agent
        .header
        .insert("Authorization".into(), "Bearer fixture".into());
    agent.max_context_tokens = 100;
    agent.compact_recent_user_messages_max_bytes = 0;
    assert_eq!(agent.run("FIRST_QUERY").unwrap(), "FIRST_REPLY\n");
    assert_eq!(agent.latest_context_tokens(), Some(100));
    assert_eq!(agent.run("SECOND_QUERY").unwrap(), "SECOND_REPLY\n");
    server.join().unwrap();
}

#[test]
fn auto_compact_retries_a_context_rejection_once_and_never_replays_partial_output() {
    for mode in [
        "recover",
        "still_full",
        "partial",
        "disabled",
        "failed_summary",
    ] {
        let count = match mode {
            "recover" | "still_full" => 4,
            "failed_summary" => 3,
            _ => 2,
        };
        let (url, server) = server(count, move |attempt, stream, request| {
            let messages = request["messages"].to_string();
            stream.write_all(SSE_HEADERS).unwrap();
            match attempt {
                0 => stream.write_all(delta("PRIOR_REPLY").as_bytes()).unwrap(),
                1 | 3 if attempt == 1 || mode == "still_full" => {
                    if mode == "partial" {
                        stream
                            .write_all(delta("ALREADY_VISIBLE").as_bytes())
                            .unwrap();
                    }
                    stream.write_all(b"data: {\"error\":{\"code\":400,\"message\":\"maximum context length exceeded\"}}\n\n").unwrap();
                    return assert_closed(stream);
                }
                2 => {
                    assert!(request.get("tools").is_none());
                    assert!(messages.contains("PRIOR_REPLY"));
                    assert!(!messages.contains("NEW_QUERY"));
                    if mode == "failed_summary" {
                        stream.write_all(b"data: {\"error\":{\"code\":400,\"message\":\"summary unavailable\"}}\n\n").unwrap();
                        return assert_closed(stream);
                    }
                    stream.write_all(delta("SUMMARY_OK").as_bytes()).unwrap();
                }
                _ => {
                    assert!(messages.contains("SUMMARY_OK"));
                    assert_eq!(messages.matches("NEW_QUERY").count(), 1);
                    stream.write_all(delta("RETRY_OK").as_bytes()).unwrap();
                }
            }
            stream.write_all(done().as_bytes()).unwrap();
            assert_closed(stream);
        });
        let mut agent = agent(url);
        agent
            .header
            .insert("Authorization".into(), "Bearer fixture".into());
        agent.auto_compact = mode != "disabled";
        assert_eq!(agent.run("OLD_QUERY").unwrap(), "PRIOR_REPLY\n");
        let result = agent.run("NEW_QUERY");
        if mode == "recover" {
            assert_eq!(result.unwrap(), "RETRY_OK\n");
        } else {
            let error = result.unwrap_err();
            let expected = if mode == "failed_summary" {
                "summary unavailable"
            } else {
                "maximum context length"
            };
            assert!(error.to_string().contains(expected), "{mode}: {error}");
            let history = serde_json::to_string(&agent.trajectory).unwrap();
            assert_eq!(history.contains("PRIOR_REPLY"), mode != "still_full");
            assert_eq!(history.matches("NEW_QUERY").count(), 1);
        }
        server.join().unwrap();
    }
}

#[test]
fn public_string_api_keeps_unknown_usage_separate_from_last_context_estimate() {
    let (url, server) = server(3, move |attempt, stream, request| {
        assert_eq!(request["stream"], true);
        stream.write_all(SSE_HEADERS).unwrap();
        stream
            .write_all(delta(if attempt == 0 { "FIRST" } else { "SECOND" }).as_bytes())
            .unwrap();
        if attempt == 0 {
            stream.write_all(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":2}}\n\n").unwrap();
        }
        if attempt == 2 {
            stream
                .write_all(b"data: {\"error\":{\"code\":503,\"message\":\"after prefix\"}}\n\n")
                .unwrap();
        } else {
            stream.write_all(done().as_bytes()).unwrap();
        }
        assert_closed(stream);
    });
    let mut agent = agent(url);
    agent
        .header
        .insert("Authorization".into(), "Bearer fixture".into());
    let first: String = agent.run("first").unwrap();
    assert_eq!(first, "FIRST\n");
    assert!(agent.status_text().contains("| **context tokens** | 9 |"));
    let second: String = agent
        .run_with_context("second", crate::agent::AgentRunContext::default())
        .unwrap();
    assert_eq!(second, "SECOND\n");
    let status = agent.status_text();
    assert!(status.contains("| **context tokens** | n/a |"), "{status}");
    assert!(
        status.contains("| **last known context tokens** | 9 |"),
        "{status}"
    );
    assert!(
        status.contains("| **completion tokens** | 2 (partial) |"),
        "{status}"
    );
    assert_eq!(agent.latest_context_tokens(), Some(9));
    assert!(agent.run("failing request").is_err());
    assert_eq!(agent.latest_context_tokens(), Some(9));
    assert!(agent.latest_request_usage.get().is_none());
    server.join().unwrap();
}

#[test]
fn real_http_prefix_is_emitted_before_done_and_cancel_closes_socket() {
    for cancel in [false, true] {
        let (release, released) = mpsc::channel();
        let (url, server) = server(1, move |_, stream, request| {
            assert_eq!(request["stream"], true);
            stream.write_all(SSE_HEADERS).unwrap();
            stream
                .write_all(delta("**LIVE_PREFIX**").as_bytes())
                .unwrap();
            released.recv_timeout(TIMEOUT).unwrap();
            if !cancel {
                stream.write_all(done().as_bytes()).unwrap();
            }
            assert_closed(stream);
        });
        let cancellation = CancellationEvent::new();
        let (sink, events) = EventSink::channel(cancellation.clone());
        let mut agent = agent(url);
        agent.output = Some(sink);
        let worker_cancel = cancellation.clone();
        let worker = thread::spawn(move || agent.request_completion(&worker_cancel));
        let mut accepted = Vec::new();
        loop {
            let event = events.recv_timeout(TIMEOUT).unwrap();
            let prefix = matches!(&event.event, OutputEvent::TextAppended { text, .. } if text == "**LIVE_PREFIX**");
            assert!(!matches!(event.event, OutputEvent::BlockFinished { .. }));
            accepted.push(event);
            if prefix {
                break;
            }
        }
        if cancel {
            cancellation.cancel();
        }
        release.send(()).unwrap();
        let result = worker.join().unwrap();
        accepted.extend(events.try_iter());
        server.join().unwrap();
        if cancel {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        } else {
            let result = result.unwrap();
            assert_eq!(result.presentation, Presentation::Emitted);
            assert_eq!(
                result.trajectory.message().unwrap().content_text().unwrap(),
                "**LIVE_PREFIX**"
            );
        }
        assert_eq!(
            accepted
                .iter()
                .filter(|e| matches!(e.event, OutputEvent::TextAppended { .. }))
                .count(),
            1
        );
    }
}

#[test]
fn idle_deadline_covers_headers_and_stalled_body() {
    for stage in ["headers", "body", "after_prefix"] {
        let (url, server) = server(1, move |_, stream, _| {
            if stage != "headers" {
                stream.write_all(SSE_HEADERS).unwrap();
            }
            if stage == "after_prefix" {
                stream.write_all(delta("PREFIX").as_bytes()).unwrap();
            }
            assert_closed(stream);
        });
        let mut agent = agent(url);
        agent.stream_idle_timeout = Duration::from_millis(40);
        let started = Instant::now();
        let error = agent
            .request_completion(&CancellationEvent::new())
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("idle"));
        assert!(started.elapsed() < Duration::from_millis(500));
        if stage == "after_prefix" {
            assert!(!is_retryable_llm_error(&error));
        }
    }
}

#[test]
fn active_streaming_requests_outlive_the_configured_total_timeout() {
    for mode in ["heartbeat", "content", "json_fallback"] {
        let (url, server) = server(1, move |_, stream, request| {
            assert_eq!(request["stream"], true);
            if mode == "json_fallback" {
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n").unwrap();
            } else {
                stream.write_all(SSE_HEADERS).unwrap();
            }
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(1150) {
                let chunk = match mode {
                    "heartbeat" => ": heartbeat\n\n".to_owned(),
                    "content" => delta("tick "),
                    _ => " ".to_owned(),
                };
                stream.write_all(chunk.as_bytes()).unwrap();
                // Controlled network pacing exercises the idle reset while the
                // whole exchange crosses the configured one-second deadline.
                thread::sleep(Duration::from_millis(20));
            }
            if mode == "json_fallback" {
                stream.write_all(br#"{"choices":[{"message":{"role":"assistant","content":"COMPLETE"},"finish_reason":"stop"}]}"#).unwrap();
                stream.shutdown(std::net::Shutdown::Write).unwrap();
            } else {
                stream.write_all(delta("COMPLETE").as_bytes()).unwrap();
                stream.write_all(done().as_bytes()).unwrap();
            }
            assert_closed(stream);
        });
        let mut config = AgentConfig::default_empty();
        config.llm_request_settings.provider = crate::agent::config::Provider::Custom;
        let custom = config.llm_request_settings.custom.as_mut().unwrap();
        custom.base_url = url;
        custom.retries = 1;
        custom.request_timeout_seconds = 1;
        custom.body.insert("stream".into(), json!(true));
        // Construct the real client with this config too: changing only the
        // coordinator's field would miss a hidden reqwest-wide total timeout.
        let mut agent = Agent::new(config);
        agent.stream_idle_timeout = Duration::from_millis(200);
        let started = Instant::now();
        let result = agent.request_completion(&CancellationEvent::new());
        server.join().unwrap();
        let result = result.unwrap();
        assert!(started.elapsed() > agent.llm_request_timeout);
        let content = result.trajectory.message().unwrap().content_text().unwrap();
        assert!(content.ends_with("COMPLETE"), "{content}");
        if mode == "content" {
            assert!(content.starts_with("tick "));
        }
    }
}

#[test]
fn json_requests_keep_total_deadline_even_while_body_bytes_arrive() {
    for explicit_false in [false, true] {
        let (url, server) = server(1, |_, stream, request| {
            assert_ne!(request["stream"], true);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n").unwrap();
            for _ in 0..60 {
                if stream.write_all(b" ").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert_closed(stream);
        });
        let mut agent = agent(url);
        agent.body.remove("stream");
        if explicit_false {
            agent.body.insert("stream".into(), json!(false));
        }
        agent.llm_request_timeout = Duration::from_millis(60);
        let error = agent
            .request_completion(&CancellationEvent::new())
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("deadline"));
    }
}

#[test]
fn retry_reuses_tools_and_messages_before_semantic_start() {
    let (url, server) = server(2, {
        let mut first = None;
        move |attempt, stream, request| {
            if attempt == 0 {
                first = Some(request.clone());
            } else {
                assert_eq!(first.as_ref().unwrap(), &request);
            }
            assert!(
                request["tools"]
                    .as_array()
                    .is_some_and(|tools| !tools.is_empty())
            );
            stream.write_all(SSE_HEADERS).unwrap();
            if attempt == 0 {
                stream.write_all(b": heartbeat\n\ndata: {\"error\":{\"code\":503,\"message\":\"retry\"}}\n\n").unwrap();
            } else {
                stream.write_all(delta("retried").as_bytes()).unwrap();
                stream.write_all(done().as_bytes()).unwrap();
            }
        }
    });
    let mut agent = agent(url);
    agent.llm_request_retries = 2;
    let result = agent.request_completion(&CancellationEvent::new()).unwrap();
    server.join().unwrap();
    assert_eq!(
        result.trajectory.message().unwrap().content_text().unwrap(),
        "retried"
    );
}

#[test]
fn no_retry_after_content_opaque_reasoning_or_tool_fragments_even_for_compact() {
    for prefix in [
        json!({"role":"assistant","content":"prefix"}),
        json!({"role":"assistant","reasoning_details":[{"type":"reasoning.encrypted","data":"opaque"}]}),
        json!({"role":"assistant","tool_calls":[{"index":0,"function":{"arguments":"{"}}]}),
    ] {
        let (url, server) = server(1, move |_, stream, _| {
            stream.write_all(SSE_HEADERS).unwrap();
            write!(stream, "data: {}\n\ndata: {{\"error\":{{\"code\":503,\"message\":\"partial failure\"}}}}\n\n", json!({"choices":[{"index":0,"delta":prefix}]})).unwrap();
        });
        let mut agent = agent(url);
        agent.llm_request_retries = 3;
        let error = agent
            .request_completion_for_messages(
                vec![ChatMessage::user("compact")],
                false,
                "compact",
                &CancellationEvent::new(),
            )
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(error.to_string(), "partial failure");
        assert!(!is_retryable_llm_error(&error));
        let error = error
            .get_ref()
            .unwrap()
            .downcast_ref::<AttemptError>()
            .unwrap();
        assert_eq!(error.attempt, 1);
        assert!(error.semantic_started);
    }
}

#[test]
fn json_fallback_uses_same_presentation_and_unknown_content_type_fails() {
    for mime in ["application/json; charset=utf-8", "text/html"] {
        let (url, server) = server(1, move |_, stream, _| {
            let body = json!({"choices":[{"message":{"role":"assistant","content":"JSON_FALLBACK", "reasoning_details":[{"type":"reasoning.summary","summary":"JSON_REASON"}]}}]}).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let cancellation = CancellationEvent::new();
        let (sink, events) = EventSink::channel(cancellation.clone());
        let mut agent = agent(url);
        agent.output = Some(sink);
        let result = agent.request_completion(&cancellation);
        server.join().unwrap();
        if mime.starts_with("application/json") {
            assert_eq!(result.unwrap().presentation, Presentation::Emitted);
            let text = events
                .try_iter()
                .filter_map(|e| match e.event {
                    OutputEvent::TextAppended { text, .. } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(text, ["JSON_REASON", "JSON_FALLBACK"]);
        } else {
            assert!(result.unwrap_err().to_string().contains("Content-Type"));
        }
    }
}

#[test]
fn full_streaming_ingress_waits_without_idle_error_and_cancel_closes_http_before_cleanup() {
    // Prepare the oversized SSE event before starting the idle clock. Waiting
    // for the consumer or serializing 2 MiB after PREFIX would create genuine
    // provider inactivity on a busy runner, before queue backpressure starts.
    let mut response = SSE_HEADERS.to_vec();
    response.extend_from_slice(delta("PREFIX").as_bytes());
    response.extend_from_slice(delta(&"x".repeat(2 * 1024 * 1024)).as_bytes());
    let (closed_tx, closed) = mpsc::channel();
    let (url, server) = server(1, move |_, stream, _| {
        stream.write_all(&response).unwrap();
        assert_closed(stream);
        closed_tx.send(()).unwrap();
    });
    let cancellation = CancellationEvent::new();
    let (sink, events) = EventSink::channel(cancellation.clone());
    let mut agent = agent(url);
    agent.output = Some(sink);
    agent.llm_request_timeout = Duration::from_millis(300);
    agent.stream_idle_timeout = Duration::from_millis(100);
    let worker_cancel = cancellation.clone();
    let worker = thread::spawn(move || agent.request_completion(&worker_cancel));
    loop {
        let event = events.recv_timeout(TIMEOUT).unwrap();
        if matches!(&event.event, OutputEvent::TextAppended { text, .. } if text == "PREFIX") {
            break;
        }
    }
    // Wait for assembly to reach enqueue, then hold the bounded consumer beyond
    // both configured timeouts. Queue backpressure is not provider inactivity.
    let event = events.recv_timeout(TIMEOUT).unwrap().event;
    let OutputEvent::TextAppended { text, .. } = event else {
        panic!("expected live text, got {event:?}");
    };
    let premature_close = closed.recv_timeout(Duration::from_millis(400));
    let started = Instant::now();
    cancellation.cancel();
    if premature_close.is_err() {
        // The actual socket must close before we make room for terminal events.
        closed.recv_timeout(TIMEOUT).unwrap();
    }
    let cancellation_elapsed = started.elapsed();
    let mut text_bytes = text.len();
    while let Ok(event) = events.recv_timeout(TIMEOUT) {
        if let OutputEvent::TextAppended { text, .. } = event.event {
            text_bytes += text.len();
        }
    }
    let error = worker.join().unwrap().unwrap_err();
    server.join().unwrap();
    assert_eq!(premature_close, Err(mpsc::RecvTimeoutError::Timeout));
    assert!(cancellation_elapsed < Duration::from_millis(250));
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(
        error
            .get_ref()
            .unwrap()
            .downcast_ref::<AttemptError>()
            .unwrap()
            .phase,
        "enqueue"
    );
    assert!(text_bytes > 0 && text_bytes < 2 * 1024 * 1024);
    assert!(!is_retryable_llm_error(&error));
}

#[test]
fn malformed_bytes_do_not_discard_a_valid_prefix_in_the_same_http_write() {
    let (url, server) = server(1, move |_, stream, _| {
        let mut response = SSE_HEADERS.to_vec();
        response.extend_from_slice(delta("KEPT_BEFORE_INVALID_UTF8").as_bytes());
        response.extend_from_slice(b"data: \xff\n\n");
        stream.write_all(&response).unwrap();
        assert_closed(stream);
    });
    let cancellation = CancellationEvent::new();
    let (sink, events) = EventSink::channel(cancellation.clone());
    let mut agent = agent(url);
    agent.output = Some(sink);
    agent.llm_request_retries = 3;
    let error = agent.request_completion(&cancellation).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(!is_retryable_llm_error(&error));
    let accepted = events
        .try_iter()
        .filter_map(|event| match event.event {
            OutputEvent::TextAppended { text, .. } => Some(text),
            _ => None,
        })
        .collect::<String>();
    assert_eq!(accepted, "KEPT_BEFORE_INVALID_UTF8");
    server.join().unwrap();
}

#[test]
fn full_ingress_cancel_and_disconnect_close_http_before_block_cleanup() {
    use crate::common::events::{OUTPUT_QUEUE_CAPACITY, Outcome};
    for disconnect in [false, true] {
        let (release, released) = mpsc::channel();
        let (sent_tx, sent) = mpsc::channel();
        let (closed_tx, closed) = mpsc::channel();
        let (url, server) = server(1, move |_, stream, _| {
            stream.write_all(SSE_HEADERS).unwrap();
            stream.write_all(delta("PREFIX").as_bytes()).unwrap();
            released.recv_timeout(TIMEOUT).unwrap();
            stream
                .write_all(delta("AFTER_FULL_QUEUE").as_bytes())
                .unwrap();
            sent_tx.send(()).unwrap();
            assert_closed(stream);
            closed_tx.send(()).unwrap();
        });
        let cancellation = CancellationEvent::new();
        let (sink, events) = EventSink::channel(cancellation.clone());
        let mut agent = agent(url);
        agent.output = Some(sink.clone());
        let worker_cancel = cancellation.clone();
        let worker = thread::spawn(move || agent.request_completion(&worker_cancel));
        while !matches!(events.recv_timeout(TIMEOUT).unwrap().event, OutputEvent::TextAppended { ref text, .. } if text == "PREFIX")
        {
        }
        for _ in 0..OUTPUT_QUEUE_CAPACITY {
            sink.emit(OutputEvent::Activity {
                phase: "Waiting for response".into(),
                detail: "".into(),
            })
            .unwrap();
        }
        release.send(()).unwrap();
        sent.recv_timeout(TIMEOUT).unwrap();
        let started = Instant::now();
        if disconnect {
            drop(events);
            closed.recv_timeout(TIMEOUT).unwrap();
        } else {
            cancellation.cancel();
            // Do not free queue slots until the socket really closes.
            closed.recv_timeout(TIMEOUT).unwrap();
            assert!(started.elapsed() < Duration::from_millis(250));
            for _ in 0..OUTPUT_QUEUE_CAPACITY {
                assert!(matches!(
                    events.recv_timeout(TIMEOUT).unwrap().event,
                    OutputEvent::Activity { .. }
                ));
            }
            let mut closed_blocks = Vec::new();
            for _ in 0..2 {
                if let OutputEvent::BlockFinished { outcome, .. } =
                    events.recv_timeout(TIMEOUT).unwrap().event
                {
                    closed_blocks.push(outcome);
                }
            }
            assert_eq!(closed_blocks, [Outcome::Completed, Outcome::Cancelled]);
        }
        let error = worker.join().unwrap().unwrap_err();
        assert!(matches!(
            error.kind(),
            io::ErrorKind::Interrupted | io::ErrorKind::BrokenPipe
        ));
        assert!(cancellation.is_cancelled());
        server.join().unwrap();
    }
}

#[test]
fn cancel_after_done_during_block_cleanup_prevents_trajectory_commit_and_tools() {
    race_after_done(false);
}

#[test]
fn queued_followups_win_before_commit_and_share_one_request_without_calls() {
    race_after_done(true);
}

fn race_after_done(followup: bool) {
    use crate::common::events::OUTPUT_QUEUE_CAPACITY;
    let cancellation = CancellationEvent::new();
    let (sink, events) = EventSink::channel(cancellation.clone());
    let directory = std::env::temp_dir().join(format!(
        "theseus-done-cancel-{}-{}",
        std::process::id(),
        next_request_id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let effect = directory.join("must-not-run");
    let command = format!("printf forbidden > '{}'", effect.display());
    let (release, released) = mpsc::channel();
    let (closed_tx, closed) = mpsc::channel();
    let (url, server) = server(
        if followup { 2 } else { 1 },
        move |attempt, stream, request| {
            if attempt == 1 {
                let messages = request["messages"].as_array().unwrap();
                assert!(messages.ends_with(&[
                    json!({"role":"assistant","content":"VALIDATED_PREFIX"}),
                    json!({"role":"user","content":"first"}),
                    json!({"role":"user","content":"second"}),
                ]));
                assert!(!request["messages"].to_string().contains("do_not_run"));
                stream.write_all(SSE_HEADERS).unwrap();
                write!(stream, "{}{}", delta("answer"), done()).unwrap();
                return;
            }
            stream.write_all(SSE_HEADERS).unwrap();
            stream
                .write_all(delta("VALIDATED_PREFIX").as_bytes())
                .unwrap();
            released.recv_timeout(TIMEOUT).unwrap();
            write!(stream, "data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"do_not_run","type":"function","function":{"name":"bash","arguments":json!({"command":command}).to_string()}}]},"finish_reason":"tool_calls"}]})).unwrap();
            assert_closed(stream);
            closed_tx.send(()).unwrap();
        },
    );
    let mut agent = agent(url);
    agent
        .header
        .insert("Authorization".into(), "Bearer fixture".into());
    let context = crate::agent::AgentRunContext {
        output: Some(sink.clone()),
        cancellation: cancellation.clone(),
        ..Default::default()
    };
    let inbox = context.inbox.clone();
    let id = sink.operation();
    inbox.open(id);
    let worker = thread::spawn(move || {
        let result = agent.run_with_context("test race", context);
        (agent, result)
    });
    while !matches!(events.recv_timeout(TIMEOUT).unwrap().event, OutputEvent::TextAppended { ref text, .. } if text == "VALIDATED_PREFIX")
    {
    }
    for _ in 0..OUTPUT_QUEUE_CAPACITY {
        sink.emit(OutputEvent::Activity {
            phase: "Waiting for response".into(),
            detail: "".into(),
        })
        .unwrap();
    }
    release.send(()).unwrap();
    // This proves DONE was validated and the runtime closed while block finishes
    // are held by a full queue. Interrupt before allowing control back to the loop.
    closed.recv_timeout(TIMEOUT).unwrap();
    if followup {
        assert!(inbox.submit(id, "first"));
        assert!(inbox.submit(id, "second"));
    } else {
        cancellation.cancel();
    }
    for _ in 0..OUTPUT_QUEUE_CAPACITY + 2 {
        events.recv_timeout(TIMEOUT).unwrap();
    }
    let (agent, result) = worker.join().unwrap();
    assert_eq!(
        result.unwrap(),
        if followup {
            "answer\n"
        } else {
            "Agent request interrupted.\n"
        }
    );
    assert!(!effect.exists());
    assert_eq!(
        agent
            .trajectory
            .iter()
            .filter_map(|entry| entry.message())
            .filter(|message| message.role == "assistant")
            .count(),
        if followup { 2 } else { 0 }
    );
    server.join().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn compact_trim_retry_preserves_streaming_and_rejects_semantic_or_protocol_retries() {
    for mode in ["trim", "semantic", "protocol"] {
        let mut first_count = 0;
        let (url, server) = server(
            if mode == "trim" { 2 } else { 1 },
            move |attempt, stream, request| {
                assert_eq!(request["stream"], true);
                assert!(request.get("tools").is_none());
                let messages = request["messages"].as_array().unwrap();
                if attempt == 0 {
                    first_count = messages.len();
                }
                if attempt == 1 {
                    assert_eq!(messages.len(), first_count - 1);
                    assert!(!request["messages"].to_string().contains("OLDEST_USER"));
                    assert!(request["messages"].to_string().contains("RECENT_USER"));
                    stream.write_all(SSE_HEADERS).unwrap();
                    stream
                        .write_all(delta("COMPACTED_SUMMARY").as_bytes())
                        .unwrap();
                    stream.write_all(done().as_bytes()).unwrap();
                } else if mode == "trim" {
                    let body = r#"{"error":{"message":"maximum context length exceeded"}}"#;
                    write!(stream, "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                } else {
                    stream.write_all(SSE_HEADERS).unwrap();
                    if mode == "semantic" {
                        stream
                            .write_all(delta("PARTIAL_PRIVATE_SUMMARY").as_bytes())
                            .unwrap();
                        stream.write_all(b"data: {\"error\":{\"code\":400,\"message\":\"maximum context length exceeded\"}}\n\n").unwrap();
                    } else {
                        stream.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":\"invalid_context_reason\"}]}\n\n").unwrap();
                    }
                }
                assert_closed(stream);
            },
        );
        let mut agent = agent(url);
        agent
            .header
            .insert("Authorization".into(), "Bearer fixture".into());
        agent.push_message(ChatMessage::user("OLDEST_USER"));
        agent.push_message(ChatMessage::user("RECENT_USER"));
        let original = serde_json::to_value(&agent.trajectory).unwrap();
        let result = agent.compact_context();
        if mode == "trim" {
            let crate::agent::compact::CompactOutcome::Compacted(result) = result.unwrap() else {
                panic!("expected compact commit")
            };
            assert_eq!(result.compact_trim_retries, 1);
            assert!(
                serde_json::to_string(&agent.trajectory)
                    .unwrap()
                    .contains("COMPACTED_SUMMARY")
            );
        } else {
            let error = result.unwrap_err();
            assert!(
                error.to_string().contains(if mode == "semantic" {
                    "maximum context"
                } else {
                    "invalid_context_reason"
                }),
                "{error}"
            );
            assert!(!allows_context_trim(&error));
            assert_eq!(serde_json::to_value(&agent.trajectory).unwrap(), original);
        }
        server.join().unwrap();
    }
}

#[test]
fn custom_uses_full_url_and_opaque_settings_without_openrouter_credentials() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/custom/chat?version=1",
        listener.local_addr().unwrap()
    );
    let mut root: Value = serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
    let settings = &mut root["llm_request_settings"];
    settings["provider"] = json!("custom");
    settings["openrouter"]["header"]["Authorization"] = json!("Bearer router-secret");
    settings["custom"] = json!({
        "base_url": url,
        "header": {"X-Api-Key":"custom-secret"},
        "body": {"model":"custom-model","stream":false,"extra":{"temperature":0.25}, "messages":[], "tools":[]},
        "retries":1
    });
    let mut config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
    config.skills.enabled = false;
    let mut agent = Agent::new(config);
    assert!(agent.status_text().contains("Custom"));
    assert!(!agent.status_text().contains("secret"));
    let worker = thread::spawn(move || {
        let (mut stream, headers, body) = crate::agent::test_http::receive(&listener);
        assert!(headers.starts_with("post /custom/chat?version=1 "));
        assert!(headers.contains("x-api-key: custom-secret"));
        assert!(!headers.contains("authorization:"));
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["model"], "custom-model");
        assert_eq!(body["extra"]["temperature"], 0.25);
        assert!(body.get("include_reasoning").is_none());
        assert!(body["messages"].to_string().contains("custom question"));
        assert!(!body["tools"].as_array().unwrap().is_empty());
        let response = json!({"choices":[{"message":{"role":"assistant","content":"CUSTOM_OK"},"finish_reason":"stop"}]}).to_string();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
    });
    assert!(agent.run("custom question").unwrap().contains("CUSTOM_OK"));
    worker.join().unwrap();
}

#[test]
fn zai_stream_preserves_glm_thinking_across_tool_calls_and_isolates_keys() {
    use crate::agent::{config::KeyProvider, test_http::receive};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut config = AgentConfig::default_empty();
    let root = std::env::temp_dir().join(format!("theseus-zai-{}", uuid::Uuid::new_v4()));
    crate::agent::test_http::install_skill(&mut config, &root);
    let settings = &mut config.llm_request_settings;
    settings.provider = Provider::Zai;
    let zai = settings.zai.as_mut().unwrap();
    zai.body.insert("model".into(), "glm-5.4".into());
    zai.header
        .insert("Authorization".into(), "Bearer old-key".into());
    zai.retries = 1;
    zai.body.insert("temperature".into(), json!(0.35));
    zai.header.insert("X-Tenant".into(), "custom-zai".into());
    let openrouter = settings.openrouter.as_mut().unwrap();
    openrouter
        .header
        .insert("Authorization".into(), "Bearer router-secret".into());
    openrouter
        .body
        .insert("model".into(), json!("router-model"));
    let mut agent = Agent::new(config);
    assert_eq!(agent.base_url, KeyProvider::Zai.endpoint());
    // An active key change must reach the very next request without a restart.
    let cancel = CancellationEvent::new();
    let (output, _events) = EventSink::channel(cancel.clone());
    crate::agent::worker::execute(
        &mut agent,
        std::path::Path::new("unused"),
        crate::agent::worker::Operation::UpdateAuthorization {
            provider: Provider::Zai,
            authorization: "Bearer zai-fixture-key".into(),
        },
        &output,
        &cancel,
    )
    .unwrap();
    agent.base_url = format!("http://{addr}/api/coding/paas/v4/chat/completions");
    let server = thread::spawn(move || {
        for turn in 0..2 {
            let (mut stream, headers, body) = receive(&listener);
            assert!(headers.starts_with("post /api/coding/paas/v4/chat/completions "));
            assert!(headers.contains("authorization: bearer zai-fixture-key\r\n"));
            assert!(!headers.contains("router-secret"));
            assert!(!body.contains("zai-fixture-key") && !body.contains("router-model"));
            assert_eq!(body.matches("REVIEW_FIXTURE").count(), 1);
            assert!(!body.contains("PRIVATE_BODY"));
            let req: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(req["model"], "glm-5.4");
            assert_eq!(req["temperature"], 0.35);
            assert!(headers.contains("x-tenant: custom-zai"));
            assert_eq!(req["tool_stream"], true);
            assert_eq!(req["thinking"]["clear_thinking"], false);
            assert!(req.get("include_reasoning").is_none());
            assert!(req.get("parallel_tool_calls").is_none());
            stream.write_all(SSE_HEADERS).unwrap();
            if turn == 0 {
                for delta in [
                    json!({"role":"assistant","reasoning_content":"check "}),
                    json!({"reasoning_content":"output"}),
                    json!({"tool_calls":[{"id":"call_1","index":0,"type":"function","function":{"name":"bash","arguments":"{\"command\":"}}]}),
                    json!({"tool_calls":[{"index":0,"function":{"arguments":"\"printf ZAI_FIXTURE\"}"}}]}),
                ] {
                    let chunk = json!({"choices":[{"index":0,"delta":delta}]});
                    write!(stream, "data: {chunk}\n\n").unwrap();
                }
                stream
                    .write_all(done().replace("stop", "tool_calls").as_bytes())
                    .unwrap();
            } else {
                let messages = req["messages"].as_array().unwrap();
                let assistant = &messages[messages.len() - 2];
                assert_eq!(assistant["reasoning_content"], "check output");
                assert!(assistant.get("reasoning").is_none());
                let tool = messages.last().unwrap();
                assert_eq!(tool["tool_call_id"], "call_1");
                assert!(tool["content"].as_str().unwrap().contains("ZAI_FIXTURE"));
                stream.write_all(delta("ZAI_OK").as_bytes()).unwrap();
                stream.write_all(done().as_bytes()).unwrap();
            }
        }
    });
    let result = agent.run("run fixture").unwrap();
    assert_eq!(result, "ZAI_OK\n");
    server.join().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn minimax_stream_round_trips_reasoning_tool_calls_and_usage() {
    let mut config = AgentConfig::default_empty();
    config.skills.enabled = false;
    config.agent_settings.build_in_tools = vec!["bash".into()];
    let settings = &mut config.llm_request_settings;
    settings.provider = Provider::MiniMax;
    settings
        .openrouter
        .as_mut()
        .unwrap()
        .header
        .insert("Authorization".into(), "Bearer other-key".into());
    let plan = settings.minimax.as_mut().unwrap();
    plan.header
        .insert("Authorization".into(), "Bearer sk-cp-fixture".into());
    plan.body.insert("model".into(), "MiniMax-M4".into());
    plan.retries = 1;
    let mut agent = Agent::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    agent.base_url = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let worker = thread::spawn(move || {
        for turn in 0..2 {
            let (mut stream, headers, body) = crate::agent::test_http::receive(&listener);
            assert!(headers.starts_with("post /v1/chat/completions "));
            assert!(headers.contains("authorization: bearer sk-cp-fixture\r\n"));
            assert!(!headers.contains("other-key") && !body.contains("sk-cp-fixture"));
            let request: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(request["model"], "MiniMax-M4");
            assert_eq!(request["stream_options"]["include_usage"], true);
            assert_eq!(request["tools"][0]["function"]["name"], "bash");
            stream.write_all(SSE_HEADERS).unwrap();
            if turn == 0 {
                for part in [
                    json!({"role":"assistant","reasoning_content":"inspect"}),
                    json!({"tool_calls":[{"id":"mm1","index":0,"type":"function","function":{"name":"bash","arguments":"{\"command\":\"printf MINIMAX_TOOL\"}"}}]}),
                ] {
                    let frame = json!({"choices":[{"index":0,"delta":part}]});
                    write!(stream, "data: {frame}\n\n").unwrap();
                }
                stream
                    .write_all(done().replace("stop", "tool_calls").as_bytes())
                    .unwrap();
            } else {
                let messages = request["messages"].as_array().unwrap();
                let assistant = &messages[messages.len() - 2];
                assert_eq!(assistant["reasoning_content"], "inspect");
                assert!(assistant.get("reasoning").is_none());
                assert_eq!(assistant["tool_calls"][0]["id"], "mm1");
                let tool = messages.last().unwrap();
                assert_eq!(tool["tool_call_id"], "mm1");
                assert!(tool["content"].as_str().unwrap().contains("MINIMAX_TOOL"));
                stream.write_all(delta("MINIMAX_OK").as_bytes()).unwrap();
                let usage =
                    json!({"choices":[],"usage":{"prompt_tokens":91,"completion_tokens":7}});
                write!(
                    stream,
                    "{}",
                    done().replace("data: [DONE]", &format!("data: {usage}\n\ndata: [DONE]"))
                )
                .unwrap();
            }
        }
    });
    assert_eq!(agent.run("check").unwrap(), "MINIMAX_OK\n");
    worker.join().unwrap();
    assert_eq!(agent.latest_context_tokens(), Some(91));
}

#[test]
fn zai_does_not_follow_redirects_to_metered_api() {
    let (url, server) = server(1, |_, stream, _| {
        stream.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /api/paas/v4/chat/completions\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    let mut config = AgentConfig::default_empty();
    config.skills.enabled = false;
    config.llm_request_settings.provider = Provider::Zai;
    let zai = config.llm_request_settings.zai.as_mut().unwrap();
    zai.body.insert("model".into(), "fixture-model".into());
    zai.header
        .insert("Authorization".into(), "Bearer zai-fixture".into());
    let mut agent = Agent::new(config);
    agent.base_url = url;
    let error = agent.run("test").unwrap_err().to_string();
    assert!(error.contains("307"), "{error}");
    server.join().unwrap();
}

#[test]
fn zai_unauthorized_explains_key_replacement_without_echoing_the_response() {
    let (url, server) = server(1, |_, stream, _| {
        let body = r#"{"error":{"message":"invalid key abc1","code":401}}"#;
        write!(stream, "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    let mut config = AgentConfig::default_empty();
    config.skills.enabled = false;
    config.llm_request_settings.provider = Provider::Zai;
    let zai = config.llm_request_settings.zai.as_mut().unwrap();
    zai.body.insert("model".into(), "fixture-model".into());
    zai.header
        .insert("Authorization".into(), "Bearer abc1".into());
    let mut agent = Agent::new(config);
    agent.base_url = url;
    let error = agent.run("test").unwrap_err().to_string();
    assert!(
        error.contains("HTTP 401")
            && error.contains("/config → Model providers → Z.ai → Update API key")
    );
    assert!(!error.contains("abc1"));
    server.join().unwrap();
}

#[test]
fn fireworks_stream_uses_its_own_credentials_and_resumes_after_tools() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut config = AgentConfig::default_empty();
    config.skills.enabled = false;
    config.agent_settings.build_in_tools = vec!["bash".into()];
    let settings = &mut config.llm_request_settings;
    settings.provider = Provider::Fireworks;
    let fireworks = settings.fireworks.as_mut().unwrap();
    fireworks
        .header
        .insert("Authorization".into(), "Bearer fw_fixture".into());
    fireworks.body.insert(
        "model".into(),
        "accounts/fireworks/models/kimi-k3p2-flash".into(),
    );
    fireworks.retries = 1;
    fireworks.body.insert("temperature".into(), json!(0.25));
    fireworks
        .header
        .insert("X-Tenant".into(), "custom-fireworks".into());
    settings
        .zai
        .as_mut()
        .unwrap()
        .header
        .insert("Authorization".into(), "Bearer zai-secret".into());
    settings
        .openrouter
        .as_mut()
        .unwrap()
        .header
        .insert("Authorization".into(), "Bearer router-secret".into());
    let mut agent = Agent::new(config);
    assert_eq!(
        agent.base_url,
        "https://api.fireworks.ai/inference/v1/chat/completions"
    );
    agent.base_url = agent
        .base_url
        .replace("https://api.fireworks.ai", &format!("http://{addr}"));
    let server = thread::spawn(move || {
        for turn in 0..2 {
            let (mut stream, headers, body) = crate::agent::test_http::receive(&listener);
            assert!(headers.starts_with("post /inference/v1/chat/completions "));
            assert!(headers.contains("authorization: bearer fw_fixture\r\n"));
            assert!(headers.contains("x-tenant: custom-fireworks"));
            assert!(
                !headers.contains("secret")
                    && !body.contains("secret")
                    && !body.contains("fw_fixture")
            );
            let request: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(request["temperature"], 0.25);
            assert_eq!(
                request["model"],
                "accounts/fireworks/models/kimi-k3p2-flash"
            );
            assert_eq!(request["stream"], true);
            assert_eq!(request["tools"][0]["function"]["name"], "bash");
            for field in [
                "thinking",
                "tool_stream",
                "include_reasoning",
                "parallel_tool_calls",
            ] {
                assert!(request.get(field).is_none());
            }
            stream.write_all(SSE_HEADERS).unwrap();
            if turn == 0 {
                for delta in [
                    json!({"role":"assistant","reasoning_content":"check environment"}),
                    json!({"tool_calls":[{"id":"fw_call","index":0,"type":"function","function":{"name":"bash","arguments":"{\"command\":"}}]}),
                    json!({"tool_calls":[{"index":0,"function":{"arguments":"\"printf FW_RESULT\"}"}}]}),
                ] {
                    let chunk = json!({"choices":[{"index":0,"delta":delta}]});
                    write!(stream, "data: {chunk}\n\n").unwrap();
                }
                stream
                    .write_all(done().replace("stop", "tool_calls").as_bytes())
                    .unwrap();
            } else {
                let messages = request["messages"].as_array().unwrap();
                let assistant = &messages[messages.len() - 2];
                assert_eq!(assistant["reasoning_content"], "check environment");
                assert!(assistant.get("reasoning").is_none());
                let tool = messages.last().unwrap();
                assert_eq!(tool["tool_call_id"], "fw_call");
                assert!(tool["content"].as_str().unwrap().contains("FW_RESULT"));
                stream.write_all(delta("FW_OK").as_bytes()).unwrap();
                let end = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":91,"completion_tokens":3,"total_tokens":94}});
                write!(stream, "data: {end}\n\ndata: [DONE]\n\n").unwrap();
            }
        }
    });
    assert_eq!(agent.run("check tool").unwrap(), "FW_OK\n");
    server.join().unwrap();
    assert_eq!(agent.latest_context_tokens(), Some(91));
}

#[test]
fn nested_usage_setting_controls_streamed_usage_requests() {
    for provider in ["litellm", "custom", "minimax"] {
        for (options, expected) in [
            (
                json!({"include_usage":true}),
                Some(json!({"include_usage":true})),
            ),
            (
                json!({"include_usage":false}),
                Some(json!({"include_usage":false})),
            ),
            (json!({"include_usage":null}), None),
            (
                json!({"include_usage":null, "extra":42}),
                Some(json!({"extra":42})),
            ),
        ] {
            let (url, worker) = server(1, move |_, stream, request| {
                assert_eq!(request["stream"], true);
                assert_eq!(
                    request.get("stream_options"),
                    expected.as_ref(),
                    "{provider}"
                );
                assert!(request.get("include_usage").is_none());
                stream.write_all(SSE_HEADERS).unwrap();
                stream.write_all(delta("ok").as_bytes()).unwrap();
                stream.write_all(done().as_bytes()).unwrap();
            });
            let mut root: Value =
                serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
            let settings = &mut root["llm_request_settings"];
            settings["provider"] = json!(provider);
            let section = &mut settings[provider];
            if provider != "minimax" {
                section["base_url"] = url.clone().into();
            }
            section["retries"] = 1.into();
            section["body"]["stream_options"] = options;
            section["body"]["model"] = "fixture".into();
            if provider != "custom" {
                section["header"]["Authorization"] = "Bearer sk-fixture".into();
            }
            let mut config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
            config.skills.enabled = false;
            let mut agent = Agent::new(config);
            if provider == "minimax" {
                // The real endpoint is pinned even for programmatic configs.
                agent.base_url = url;
            }
            assert_eq!(agent.run("test").unwrap(), "ok\n");
            worker.join().unwrap();
        }
    }
}

#[test]
fn key_providers_reject_redirects_and_hide_invalid_keys() {
    for (provider, status) in [
        (Provider::Fireworks, 307),
        (Provider::Fireworks, 401),
        (Provider::LiteLlm, 307),
        (Provider::LiteLlm, 401),
        (Provider::LiteLlm, 403),
        (Provider::MiniMax, 307),
        (Provider::MiniMax, 401),
        (Provider::MiniMax, 403),
    ] {
        let (url, server) = server(1, move |_, stream, _| {
            let body = if status >= 400 {
                r#"{"error":{"message":"bad key fw_secret"}}"#
            } else {
                ""
            };
            write!(stream, "HTTP/1.1 {status} Error\r\nLocation: /redirect\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let mut config = AgentConfig::default_empty();
        config.skills.enabled = false;
        config.llm_request_settings.provider = provider;
        let settings = config.llm_request_settings.get_mut(provider).unwrap();
        settings.body.insert("model".into(), "fixture-model".into());
        settings
            .header
            .insert("Authorization".into(), "Bearer fw_secret".into());
        let mut agent = Agent::new(config);
        agent.base_url = url;
        let error = agent.run("test").unwrap_err().to_string();
        assert!(error.contains(&status.to_string()), "{error}");
        assert!(!error.contains("fw_secret"));
        if status >= 400 {
            let help = match provider {
                Provider::LiteLlm => "Model providers → LiteLLM",
                Provider::MiniMax => "Model providers → MiniMax M Plan",
                Provider::Fireworks => "Fireworks AI → Update API key",
                _ => unreachable!(),
            };
            assert!(error.contains(help), "{error}");
        }
        server.join().unwrap();
    }
}

#[cfg(unix)]
#[path = "parallel_tests.rs"]
mod parallel_tests;
