use super::*;

fn at_prompt(screen: &vt100::Screen, text: &str, color: vt100::Color) -> bool {
    let (row, col) = screen.cursor_position();
    let marker = text.find('>').unwrap() as u16;
    !screen.hide_cursor()
        && usize::from(col) == text.chars().count()
        && screen
            .rows(0, SIZE.cols)
            .nth(row.into())
            .is_some_and(|line| line.trim_end() == text.trim_end())
        && screen
            .cell(row, marker)
            .is_some_and(|cell| cell.fgcolor() == color)
}

fn answer(ui: &Ui, submitted: &str, reply: &str) -> io::Result<()> {
    let request = ui.server.request()?;
    assert_eq!(
        request["messages"].as_array().unwrap().last().unwrap()["content"],
        submitted
    );
    ui.server.headers()?;
    ui.server.content(reply)?;
    ui.server.finish("stop")?;
    ui.wait(|s| {
        s.contents().contains(reply)
            && spinner(s).is_none()
            && at_prompt(s, "tester theseus-shell> ", vt100::Color::Default)
    })?;
    Ok(())
}

#[test]
fn route_preview_matches_shell_and_http_and_resets_after_submit_or_cancel() -> io::Result<()> {
    use vt100::Color::{Default, Idx};
    let mut ui = Ui::start()?;
    ui.app.write("\x0cecho hello")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> echo hello", Idx(2)))?;
    ui.xterm_checkpoint("shell");
    ui.app.write("\x07")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell [agent]> echo hello", Idx(6)))?;
    ui.xterm_checkpoint("forced-agent");
    ui.resize(SIZE.rows, 26)?;
    ui.wait(|s| s.contents().contains("…[agent]> e") && !s.hide_cursor())?;
    ui.resize(SIZE.rows, SIZE.cols)?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell [agent]> echo hello", Idx(6)))?;
    ui.app.write("!\r")?;
    answer(&ui, "echo hello!", "AGENT_REPLY")?;
    ui.app.write("\x1b[A")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> /ask echo hello!", Idx(6)))?;
    ui.app.write("\x15echo hello\x07\x07")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> echo hello", Idx(2)))?;
    ui.app.write("\x15покажи файлы")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> покажи файлы", Idx(6)))?;
    ui.xterm_checkpoint("agent");
    ui.app.write("\r")?;
    answer(&ui, "покажи файлы", "AUTO_REPLY")?;
    // 'find' is an agent lead word. A shell function makes both paths observable.
    ui.app
        .write("/shell find() { printf 'FOUND_%s\\n' \"$1\"; }\r")?;
    ui.wait(|s| {
        s.contents().contains("find()") && at_prompt(s, "tester theseus-shell> ", Default)
    })?;
    ui.app.write("find biggest file")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> find biggest file", Idx(6)))?;
    ui.app.write("\x07")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell [shell]> find biggest file", Idx(2)))?;
    ui.xterm_checkpoint("forced-shell");
    ui.app.write("\r")?;
    ui.wait(|s| {
        s.contents().contains("FOUND_biggest") && at_prompt(s, "tester theseus-shell> ", Default)
    })?;
    ui.app.write("\x1b[A")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> /shell find biggest file", Idx(2)))?;
    ui.app.write("\x15pwd\x07\x03pwd")?;
    ui.wait(|s| {
        s.contents().contains("Interrupted.") && at_prompt(s, "tester theseus-shell> pwd", Idx(2))
    })?;
    ui.app.write("\x15/help\x07")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> /help", Default))?;
    ui.xterm_checkpoint("special");
    ui.app.write("\x15/ask echo hello\x07\r")?;
    answer(&ui, "echo hello", "EXPLICIT_REPLY")?;
    ui.export_xterm("command-routing")?;
    ui.app.exit()
}

#[test]
fn hidden_route_keeps_automatic_dispatch_and_manual_labels() -> io::Result<()> {
    use vt100::Color::{Default, Idx};
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut settings = theseus::agent::AgentConfig::load_or_create_at(&path)?.config;
    settings.shell_settings.prompt.show_route = false;
    settings.save_at(&path)?;
    let mut ui = Ui::start_in(home, server, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    ui.app.write("\x0cecho hello")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> echo hello", Default))?;
    ui.xterm_checkpoint("shell");
    ui.app.write("\x07")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell [agent]> echo hello", Idx(6)))?;
    ui.xterm_checkpoint("forced-agent");
    ui.app.write("\x07\r")?;
    ui.wait(|s| {
        s.contents().lines().any(|line| line == "hello")
            && at_prompt(s, "tester theseus-shell> ", Default)
    })?;
    ui.app.write("покажи файлы")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> покажи файлы", Default))?;
    ui.xterm_checkpoint("agent");
    ui.app.write("\r")?;
    answer(&ui, "покажи файлы", "AUTO_REPLY")?;
    ui.export_xterm("hidden-route")?;
    ui.app.exit()
}

#[test]
fn no_color_shows_text_routes_only_for_routable_drafts() -> io::Result<()> {
    let mut app = ApplicationPty::start_without_color()?;
    for (draft, expected) in [
        ("echo hi", " [shell]> echo hi"),
        ("что умеешь", " [agent]> что умеешь"),
        ("/help", "> /help"),
    ] {
        app.write(&format!("\x15{draft}"))?;
        app.wait_until(|bytes| {
            screen_text(bytes).contains(&format!("tester theseus-shell{expected}"))
        })?;
    }
    app.write("\x15")?;
    app.exit()
}

#[test]
fn live_alias_function_and_executable_preview_and_run_in_the_shell() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    let mut app = ApplicationPty::start_with_shell(home, &cwd, Some(Path::new("/bin/bash")))?;
    app.write("routefn() { echo RAN_\"$1\"; }; alias routealias=routefn; echo ROUTE_\"READY\"\r")?;
    app.wait_until(|b| settled_prompt_is_visible(b) && screen_text(b).contains("ROUTE_READY"))?;
    for (command, result) in [
        ("routefn fn", "RAN_fn"),
        ("routealias alias", "RAN_alias"),
        ("/bin/echo executable", "executable"),
    ] {
        app.write(command)?;
        app.wait_until(|b| {
            let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
            parser.process(b);
            at_prompt(
                parser.screen(),
                &format!("tester theseus-shell> {command}"),
                vt100::Color::Idx(2),
            )
        })?;
        app.write("\r")?;
        app.wait_until(|b| {
            settled_prompt_is_visible(b) && screen_rows(b).iter().any(|line| line == result)
        })?;
    }
    app.exit()
}
