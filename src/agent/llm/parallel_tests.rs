//! Exercise the complete agent loop against a local streaming provider.
use super::*;
use crate::{
    agent::AgentRunContext,
    common::{events::BlockKind, tmp_files::JobDirectory},
    shell::pty::{PersistentShellConfig, PersistentShellSession},
};

fn setup(
    url: String,
    dir: &JobDirectory,
    interactive: bool,
) -> (Agent, AgentRunContext, Option<PersistentShellSession>) {
    let mut agent = agent(url);
    agent
        .header
        .insert("Authorization".into(), "Bearer fixture".into());
    let mut context = AgentRunContext {
        shell: "/bin/sh".into(),
        working_dir: Some(dir.0.clone()),
        tmp_dir: Some(dir.0.clone()),
        ..Default::default()
    };
    let mut shell = interactive.then(|| {
        PersistentShellSession::start(PersistentShellConfig {
            shell: context.shell.clone(),
            env_vars: vec![("HOME".into(), dir.0.display().to_string())],
            working_dir: context.working_dir.clone(),
        })
        .unwrap()
    });
    context.shell_session = shell.as_mut().map(|s| s.tool_shell().unwrap());
    (agent, context, shell)
}

#[test]
fn parallel_tool_turn_round_trips_ordered_results_for_both_shell_modes() {
    for interactive in [false, true] {
        let dir = JobDirectory::new().unwrap();
        let (url, mock) = server(2, |turn, stream, req| {
            stream.write_all(SSE_HEADERS).unwrap();
            if turn == 0 {
                let bash = req["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|tool| tool["function"]["name"] == "bash")
                    .unwrap();
                assert_eq!(
                    bash["function"]["parameters"]["properties"]["independent"]["default"],
                    false
                );
                // Neither shell can finish successfully if they run one at a time.
                // Only the first call reads the file written before the batch.
                let calls = [
                    ("write_file", json!({"path":"input","content":"INPUT"})),
                    (
                        "bash",
                        json!({"independent":true,"command":"touch first; i=0; while [ ! -f second ] && [ $i -lt 80 ]; do sleep 0.02; i=$((i+1)); done; test -f second || exit 90; cat input; printf '_%s\\n' ONE; printf 'A' > a; exit 17"}),
                    ),
                    (
                        "bash",
                        json!({"independent":true,"command":"touch second; i=0; while [ ! -f first ] && [ $i -lt 80 ]; do sleep 0.02; i=$((i+1)); done; test -f first || exit 91; printf 'ERR_%s\\n' TWO >&2; printf 'B' > b"}),
                    ),
                    ("bash", json!({"command":"cat a b > both"})),
                    ("read_file", json!({"path":"both","line_numbers":false})),
                    ("read_file", json!({"path":"missing"})),
                    ("write_file", json!({"path":"both","content":"later"})),
                ];
                stream.write_all(delta("").as_bytes()).unwrap();
                for (i, (name, args)) in calls.into_iter().enumerate() {
                    let call = json!({"index":i, "id":format!("id_{i}"), "type":"function", "function":{"name":name,"arguments":args.to_string()}});
                    let frame = json!({"choices":[{"index":0,"delta":{"tool_calls":[call]}}]});
                    write!(stream, "data: {frame}\n\n").unwrap();
                }
                stream.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n").unwrap();
            } else {
                let results: Vec<_> = req["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|msg| msg["role"] == "tool")
                    .collect();
                assert_eq!(results.len(), 7);
                for (i, msg) in results.iter().enumerate() {
                    assert_eq!(msg["tool_call_id"], format!("id_{i}"));
                }
                let text = |i: usize| results[i]["content"].as_str().unwrap();
                assert!(
                    text(1).starts_with("status: 17\n") && text(1).contains("INPUT_ONE"),
                    "{}",
                    text(1)
                );
                assert!(
                    text(2).starts_with("status: 0\n") && text(2).contains("ERR_TWO"),
                    "{}",
                    text(2)
                );
                assert!(!text(1).contains("ERR_TWO") && !text(2).contains("INPUT_ONE"));
                assert!(text(3).starts_with("status: 0\n"));
                assert_eq!(text(4).trim(), "AB");
                assert!(text(5).contains("failed"));
                stream.write_all(delta("ALL_DONE").as_bytes()).unwrap();
                stream.write_all(done().as_bytes()).unwrap();
            }
        });
        let (mut agent, mut context, _shell) = setup(url, &dir, interactive);
        let (sink, events) = EventSink::channel(context.cancellation.clone());
        context.output = Some(sink);
        let reader = thread::spawn(move || {
            let mut outputs = Vec::new();
            for event in events {
                match event.event {
                    OutputEvent::BlockStarted {
                        id,
                        kind: BlockKind::ToolOutput(_),
                    } => outputs.push((id, Vec::new())),
                    OutputEvent::BytesAppended { id, bytes, .. } => {
                        if let Some((_, data)) = outputs.iter_mut().find(|(key, _)| *key == id) {
                            data.extend(bytes);
                        }
                    }
                    _ => {}
                }
            }
            outputs
                .into_iter()
                .map(|(_, bytes)| String::from_utf8(bytes).unwrap())
                .collect::<Vec<_>>()
        });
        let answer = agent.run_with_context("run", context);
        drop(agent);
        let outputs = reader.join().unwrap();
        assert_eq!(answer.unwrap(), "ALL_DONE\n");
        mock.join().unwrap();
        assert_eq!(outputs, ["INPUT_ONE\n", "ERR_TWO\n", ""]);
        assert_eq!(
            std::fs::read_to_string(dir.0.join("both")).unwrap(),
            "later"
        );
    }
}

#[test]
fn parallel_cancel_stops_both_commands_and_pairs_pending_calls() {
    for interactive in [true, false] {
        let dir = JobDirectory::new().unwrap();
        let (url, mock) = server(1, |_, stream, _| {
            stream.write_all(SSE_HEADERS).unwrap();
            let calls = (0..3).map(|i| {
                let args = if i < 2 {
                    json!({"command":"exec sh -c 'echo $$; exec sleep 20'", "independent":true})
                } else {
                    json!({"command":"touch never"})
                };
                json!({"index":i,"id":format!("c{i}"),"type":"function","function":{"name":"bash","arguments":args.to_string()}})
            }).collect::<Vec<_>>();
            let frame = json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}]});
            write!(stream, "data: {frame}\n\ndata: [DONE]\n\n").unwrap();
        });
        let (mut agent, mut context, shell) = setup(url, &dir, interactive);
        let cancel = context.cancellation.clone();
        let (sink, events) = EventSink::channel(cancel.clone());
        context.output = Some(sink);
        let worker = thread::spawn(move || {
            let result = agent.run_with_context("run", context);
            (result, agent)
        });
        let mut pids = std::collections::HashMap::new();
        let until = Instant::now() + TIMEOUT;
        while let Ok(event) = events.recv_timeout(until.saturating_duration_since(Instant::now())) {
            match event.event {
                OutputEvent::BlockStarted {
                    id,
                    kind: BlockKind::ToolOutput(_),
                } => {
                    pids.insert(id, String::new());
                }
                OutputEvent::BytesAppended { id, bytes, .. } if pids.contains_key(&id) => {
                    pids.get_mut(&id)
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&bytes));
                    if pids.len() == 2 && pids.values().all(|s| s.ends_with('\n')) {
                        break;
                    }
                }
                _ => {}
            }
        }
        cancel.cancel();
        let (result, agent) = worker.join().unwrap();
        mock.join().unwrap();
        assert_eq!(result.unwrap(), "Agent tool execution interrupted.\n");
        assert_eq!(pids.len(), 2);
        for pid in pids.values() {
            let pid: i32 = pid.trim().parse().unwrap();
            let until = Instant::now() + TIMEOUT;
            while unsafe { libc::kill(pid, 0) } == 0 {
                // In a container PID 1 may not reap an orphaned zombie.
                #[cfg(target_os = "linux")]
                if std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|stat| stat.contains(") Z "))
                {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "child {pid} still alive, interactive={interactive}"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(!dir.0.join("never").exists());
        let messages = agent.completion_messages();
        let replies: Vec<_> = messages.iter().filter(|msg| msg.role == "tool").collect();
        assert_eq!(replies.len(), 3);
        for (i, msg) in replies.iter().enumerate() {
            assert_eq!(msg.tool_call_id.as_ref().unwrap(), &format!("c{i}"));
            assert!(msg.content_text().unwrap().contains("interrupted"));
        }
        if let Some(mut shell) = shell {
            let out = shell.run_command("printf READY").unwrap();
            assert!(out.transcript_lossy().contains("READY"));
        }
    }
}

#[test]
fn parallel_opt_in_does_not_cross_an_unmarked_command() {
    let dir = JobDirectory::new().unwrap();
    let (url, mock) = server(2, |turn, stream, request| {
        let message = if turn == 0 {
            let commands = [
                json!({"command":"printf A > state","independent":true}),
                json!({"command":"cat state; printf B > state"}),
                json!({"command":"cat state; printf C > state","independent":true}),
                json!({"command":"cat state; printf D > state","independent":false}),
                json!({"command":"cat state","independent":true}),
            ];
            let calls = commands.into_iter().enumerate().map(|(i,args)| {
                json!({"id":format!("step{i}"),"type":"function","function":{"name":"bash","arguments":args.to_string()}})
            }).collect::<Vec<_>>();
            json!({"role":"assistant","content":null,"tool_calls":calls})
        } else {
            let results = request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|message| message["role"] == "tool")
                .map(|message| {
                    message["content"]
                        .as_str()
                        .unwrap()
                        .split_once("Output:\n")
                        .unwrap()
                        .1
                })
                .collect::<Vec<_>>();
            assert_eq!(results, ["", "A", "B", "C", "D"]);
            json!({"role":"assistant","content":"ORDER_OK"})
        };
        let body = json!({"choices":[{"message":message}]}).to_string();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    let (mut agent, mut context, _shell) = setup(url, &dir, false);
    agent.tool_output_lines = Some(0);
    let (sink, events) = EventSink::channel(context.cancellation.clone());
    context.output = Some(sink);
    assert_eq!(
        agent.run_with_context("run", context).unwrap(),
        "ORDER_OK\n"
    );
    mock.join().unwrap();
    let blocks = events.try_iter().filter_map(|e| match e.event {
        OutputEvent::BlockStarted {
            kind: BlockKind::ToolOutput(_),
            ..
        } => panic!("hidden output"),
        OutputEvent::BlockStarted {
            kind: BlockKind::ToolPreview,
            ..
        } => Some(()),
        _ => None,
    });
    assert_eq!(blocks.count(), 5);
}

#[test]
fn background_bash_releases_the_shell_and_exposes_live_log_to_next_tool() {
    for interactive in [false, true] {
        let dir = JobDirectory::new().unwrap();
        let (url, mock) = server(3, |turn, stream, req| {
            stream.write_all(SSE_HEADERS).unwrap();
            let messages = req["messages"].as_array().unwrap();
            let last = messages.last().unwrap();
            let (name, args) = match turn {
                0 => {
                    let bash = req["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|t| t["function"]["name"] == "bash")
                        .unwrap();
                    let props = &bash["function"]["parameters"]["properties"];
                    assert_eq!(props["background"]["default"], false);
                    assert_eq!(props["wait_seconds"]["default"], 2);
                    (
                        "bash",
                        json!({
                            "background": true, "wait_seconds": 1, "independent": true,
                            "command": "echo READY_$BG_VAR; echo DIAG >&2; while [ ! -f release ]; do sleep 0.02; done; echo LATE; exec sleep 30"
                        }),
                    )
                }
                1 => {
                    assert_eq!(last["tool_call_id"], "job_0");
                    let result = last["content"].as_str().unwrap();
                    assert!(
                        result.starts_with("Background PID ") && result.contains("(running)"),
                        "{result}"
                    );
                    assert!(
                        result.contains("READY_fixture\nDIAG\n") && !result.contains("LATE"),
                        "{result}"
                    );
                    let path = result
                        .lines()
                        .find_map(|line| line.strip_prefix("Command output log: "))
                        .unwrap();
                    (
                        "bash",
                        json!({
                            "command": format!("touch release; i=0; while ! grep -q LATE '{path}' && [ $i -lt 60 ]; do sleep 0.02; i=$((i+1)); done; tail -1 '{path}'")
                        }),
                    )
                }
                _ => {
                    assert_eq!(last["tool_call_id"], "job_1");
                    let result = last["content"].as_str().unwrap();
                    assert!(result.ends_with("Output:\nLATE\n"), "{result}");
                    stream
                        .write_all(delta("SERVER_CHECKED").as_bytes())
                        .unwrap();
                    stream.write_all(done().as_bytes()).unwrap();
                    return;
                }
            };
            let call = json!({"index":0,"id":format!("job_{turn}"),"type":"function","function":{"name":name,"arguments":args.to_string()}});
            let frame =
                json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[call]}}]});
            write!(stream, "data: {frame}\n\n").unwrap();
            stream.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n").unwrap();
        });
        let (mut agent, mut context, mut shell) = setup(url, &dir, interactive);
        if let Some(session) = &mut shell {
            session.run_command("export BG_VAR=fixture").unwrap();
            context.shell_session = Some(session.tool_shell().unwrap());
        } else {
            context.env_vars.push(("BG_VAR".into(), "fixture".into()));
        }
        let (sink, _events) = EventSink::channel(context.cancellation.clone());
        context.output = Some(sink);
        let jobs = context.background.clone();
        let answer = agent.run_with_context("start and check", context);
        assert_eq!(answer.as_deref().unwrap(), "SERVER_CHECKED\n");
        mock.join().unwrap();

        assert_eq!(jobs.request_stop(None).len(), 1);
    }
}
