use super::*;
use std::io::{BufRead, BufReader};
use std::process::Stdio;

const OPEN: &str = "/config\r\x1b[B\r\x1b[B\x1b[B\x1b[B\x1b[B\r";
const KEY: &str = "sk-private-fixture";

struct Gateway(TcpListener);
impl Gateway {
    fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        Ok(Self(listener))
    }
    fn base(&self) -> String {
        format!("http://{}/proxy/v1", self.0.local_addr().unwrap())
    }
    fn reply(&self, request: &str, key: &str, response: &str) -> io::Result<Option<Value>> {
        let start = Instant::now();
        let mut stream = loop {
            match self.0.accept() {
                Ok((s, _)) => break s,
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock && start.elapsed() < WAIT_TIMEOUT =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("gateway {} did not receive {request}", self.base()),
                    ));
                }
                Err(e) => return Err(e),
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(WAIT_TIMEOUT))?;
        let mut reader = BufReader::new(&stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(reader.read_line(&mut headers)? > 0);
        }
        assert_eq!(
            headers.lines().next(),
            Some(format!("{request} HTTP/1.1").as_str())
        );
        assert!(
            headers
                .lines()
                .any(|line| line.eq_ignore_ascii_case(&format!("authorization: Bearer {key}")))
        );
        let body = if request.starts_with("POST") {
            let size = headers
                .lines()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length: ")?
                        .parse::<usize>()
                        .ok()
                })
                .unwrap();
            let mut bytes = vec![0; size];
            reader.read_exact(&mut bytes)?;
            Some(serde_json::from_slice(&bytes)?)
        } else {
            None
        };
        let content = if body.is_some() {
            "text/event-stream"
        } else {
            "application/json"
        };
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: {content}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
            response.len()
        )?;
        Ok(body)
    }
    fn models(&self, key: &str) -> io::Result<()> {
        let catalog = json!({"object":"list","data":[
            {"id":"corp/alpha","object":"model"},
            {"id":"corp/beta","owned_by":"openai"}
        ]});
        self.reply("GET /proxy/v1/models", key, &catalog.to_string())?;
        Ok(())
    }

    fn chat(&self, key: &str, text: &str) -> io::Result<()> {
        let delta = json!({"choices":[{"index":0,"delta":{"role":"assistant","content":text}}]});
        let stop = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
        let usage = json!({"choices":[], "usage":{
            "prompt_tokens":87, "completion_tokens":13, "total_tokens":100,
            "completion_tokens_details":{"reasoning_tokens":5}
        }});
        let response =
            format!("data: {delta}\n\ndata: {stop}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
        let request = self
            .reply("POST /proxy/v1/chat/completions", key, &response)?
            .unwrap();
        assert_eq!(request["model"], "corp/beta");
        assert_eq!(request["stream"], true);
        assert_eq!(request["stream_options"], json!({"include_usage": true}));
        assert_eq!(request["tools"][0]["function"]["name"], "bash");
        assert!(request.get("thinking").is_none());
        assert!(!request.to_string().contains(key));
        Ok(())
    }
}

// Closing the picker starts an asynchronous configuration update. The editor
// may be visible before the worker has applied the gateway or rotated key.
fn select_beta(ui: &mut Ui) -> io::Result<()> {
    ui.app.write("beta\r")?;
    ui.wait(|s| s.contents().contains("> 2. No — Text only"))?;
    ui.app.write("\r")?;
    ui.wait(|screen| {
        !screen.hide_cursor()
            && screen
                .contents()
                .trim_end()
                .ends_with("Config saved. LiteLLM activated · corp/beta\ntester theseus-shell>")
    })?;
    Ok(())
}

fn ask(ui: &mut Ui, gateway: &Gateway, key: &str, prompt: &str, reply: &str) -> io::Result<()> {
    let start = ui.app.transcript_len();
    ui.app.write(&format!("/ask {prompt}\r"))?;
    gateway.chat(key, reply)?;
    ui.app
        .wait_until(|bytes| find_bytes(&bytes[start..], b"\x1b]133;D;0\x07").is_some())?;
    ui.wait(|s| s.contents().contains(reply) && !s.hide_cursor())?;
    Ok(())
}

#[test]
fn litellm_discovers_models_streams_and_switches_gateways_atomically() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let path = ui.app.home.join(".theseus/config.jsonc");
    let settings = || -> io::Result<Value> {
        Ok(serde_json::from_slice::<Value>(&fs::read(&path)?)?["llm_request_settings"].clone())
    };
    let initial = settings()?;
    let gateway = Gateway::start()?;
    ui.app.write(OPEN)?;
    ui.wait(|s| s.contents().contains("LiteLLM base URL"))?;
    ui.app.write("bad-url\r")?;
    ui.wait(|s| s.contents().contains("Invalid LiteLLM base URL"))?;
    ui.app
        .write(&format!("\x1b[200~{}/\x1b[201~\r", gateway.base()))?;
    ui.wait(|s| s.contents().contains("LiteLLM API key:"))?;
    ui.app.write(&format!("\x1b[200~Bearer {KEY}\x1b[201~"))?;
    ui.wait(|s| s.contents().contains("LiteLLM API key: ****"))?;
    ui.xterm_checkpoint("masked");
    ui.app.write("\r")?;
    gateway.models(KEY)?;
    ui.wait(|s| s.contents().contains("corp/alpha") && s.contents().contains("corp/beta"))?;
    ui.xterm_checkpoint("models");
    assert_eq!(settings()?, initial);
    select_beta(&mut ui)?;
    let saved = settings()?;
    assert_eq!(saved["provider"], "litellm");
    assert_eq!(saved["litellm"]["base_url"], gateway.base());
    assert_eq!(
        saved["litellm"]["header"]["Authorization"],
        format!("Bearer {KEY}")
    );
    assert_eq!(
        saved["litellm"]["body"]["stream_options"]["include_usage"],
        true
    );
    assert_eq!(saved["openrouter"], initial["openrouter"]);
    ask(&mut ui, &gateway, KEY, "first", "GATEWAY_OK")?;
    ui.app.write("/status\r")?;
    ui.wait(|s| {
        metric(s, "context tokens", "87")
            && metric(s, "last known context tokens", "87")
            && metric(s, "completion tokens", "13")
            && metric(s, "reasoning tokens", "5")
            && !s.hide_cursor()
    })?;
    ui.app.write("/config\r\r")?;
    ui.wait(|s| {
        s.contents().contains("LiteLLM, cache") && s.contents().contains("corp/beta (current)")
    })?;
    ui.app.write("\x03")?;
    ui.wait(|s| s.contents().contains("Config cancelled"))?;

    let other = Gateway::start()?;
    ui.app.write(OPEN)?;
    ui.wait(|s| s.contents().contains("Change base URL"))?;
    ui.app.write(&format!("\x1b[B\x1b[B\r{}\r", other.base()))?;
    ui.wait(|s| {
        s.contents()
            .lines()
            .last()
            .is_some_and(|l| l.contains("LiteLLM API key:"))
    })?;
    assert!(other.0.accept().is_err());
    ui.app.write(&format!("{KEY}\r"))?;
    other.models(KEY)?;
    ui.wait(|s| {
        s.contents().contains("Select model (LiteLLM)") && s.contents().contains("corp/beta")
    })?;
    ui.app.write("\x03")?;
    ui.wait(|s| !s.hide_cursor() && !s.contents().contains("Select model (LiteLLM)"))?;
    assert_eq!(settings()?, saved);
    ui.app.write(OPEN)?;
    ui.wait(|s| s.contents().contains("Change base URL"))?;
    ui.app
        .write(&format!("\x1b[B\x1b[B\r{}\r{KEY}\r", other.base()))?;
    ui.wait(|s| s.contents().contains("Select model (LiteLLM, cache)"))?;
    select_beta(&mut ui)?;
    assert_eq!(settings()?["litellm"]["base_url"], other.base());
    ask(&mut ui, &other, KEY, "second", "SECOND_OK")?;

    let rotated = "sk-rotated-fixture";
    ui.app.write(OPEN)?;
    ui.wait(|s| s.contents().contains("Update API key"))?;
    ui.app.write(&format!("\x1b[B\r{rotated}\r"))?;
    other.models(rotated)?;
    ui.wait(|s| s.contents().contains("Select model (LiteLLM)"))?;
    select_beta(&mut ui)?;
    assert_eq!(
        settings()?["litellm"]["header"]["Authorization"],
        format!("Bearer {rotated}")
    );
    ask(&mut ui, &other, rotated, "third", "ROTATED_OK")?;
    ui.export_xterm("litellm")?;
    for key in [KEY, rotated] {
        assert!(!String::from_utf8_lossy(&ui.app.transcript()).contains(key));
        assert!(
            !log_events(&ui.app.home)?
                .iter()
                .any(|e| e.to_string().contains(key))
        );
        assert!(
            !history_entries(&ui.app.home)?
                .iter()
                .any(|e| e.to_string().contains(key))
        );
    }
    ui.app.exit()
}

#[test]
fn litellm_plain_config_and_prompt_use_custom_file_and_gateway() -> io::Result<()> {
    let (home, _server) = SseServer::start()?;
    let config = home.join("custom.jsonc");
    fs::rename(home.join(".theseus/config.jsonc"), &config)?;
    let gateway = Gateway::start()?;
    let run = |args: &[&str]| {
        ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
            .arg("--config")
            .arg(&config)
            .args(args)
            .env("HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    let mut child = run(&["/config"])?;
    writeln!(
        child.stdin.take().unwrap(),
        "2\n5\n{}\n{KEY}\nbeta\n2",
        gateway.base()
    )?;
    gateway.models(KEY)?;
    let output = wait_cli_exit(child, WAIT_TIMEOUT)?;
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains(KEY));
    let child = run(&["-p", "hello"])?;
    gateway.chat(KEY, "GATEWAY_OK")?;
    let output = wait_cli_exit(child, WAIT_TIMEOUT)?;
    assert_eq!(output.stdout, b"GATEWAY_OK\n");
    assert!(!home.join(".theseus/config.jsonc").exists());
    fs::remove_dir_all(home)
}
