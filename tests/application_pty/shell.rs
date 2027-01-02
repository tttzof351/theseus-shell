use super::*;

#[cfg(unix)]
#[test]
fn exit_drains_zsh_shutdown_output_and_reaps_the_shell() -> io::Result<()> {
    let shell = Path::new("/bin/zsh");
    if !shell.exists() {
        return Ok(());
    }
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    fs::write(
        home.join(".zshrc"),
        r#"print -r -- $$ > "$HOME/pid"
TRAPHUP() {
    repeat 128 print -r -- ${(l:1024::x:)}
    print done > "$HOME/finished"
    builtin exit 0
}
"#,
    )?;
    let mut app = ApplicationPty::start_with_shell(home, &cwd, Some(shell))?;
    let pid: i32 = fs::read_to_string(app.home.join("pid"))?
        .trim()
        .parse()
        .unwrap();
    app.write("/exit\r")?;
    app.wait_for_exit()?;
    assert!(app.home.join("finished").exists(), "blocked zsh exit hook");
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "zsh still exists");
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    Ok(())
}

#[test]
fn interactive_shell_reports_startup_and_changed_directories_to_the_terminal() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    let subdir = "папка #1%";
    fs::create_dir_all(cwd.join(subdir))?;
    let cwd = cwd.canonicalize()?;
    let mut app = ApplicationPty::start_with_shell(home, &cwd, Some(Path::new("/bin/sh")))?;
    let initial = app.transcript();
    let raw = String::from_utf8_lossy(&initial);
    let system = rustix::system::uname();
    let host = system.nodename().to_str().unwrap();
    let prefix = format!(
        "\x1b]7;file://{host}{}",
        reqwest::Url::from_file_path(&cwd).unwrap().path()
    );
    assert!(raw.contains(&format!("{prefix}\x1b\\")));
    assert!(raw.contains("\x1b[22;0t\x1b]0;theseus-shell\x1b\\"));

    // The directory can change even if the command ultimately fails.
    app.write(&format!("cd '{subdir}' && false\r"))?;
    let changed = app.wait_until(|bytes| screen_text(bytes).contains("tester папка #1%>"))?;
    let report = format!("{prefix}/%D0%BF%D0%B0%D0%BF%D0%BA%D0%B0%20%231%25\x1b\\");
    assert!(find_bytes(&changed, report.as_bytes()).is_some());
    let title = format!("\x1b]0;{subdir}\x1b\\");
    assert!(find_bytes(&changed, title.as_bytes()).is_some());
    assert!(!screen_text(&changed).contains("file://"));

    // A child can change the title without changing the working directory.
    let offset = app.transcript_len();
    app.write("printf '\\033]0;temporary\\007'\r")?;
    app.wait_until(|bytes| {
        let output = String::from_utf8_lossy(&bytes[offset..]);
        output
            .split_once("\x1b]0;temporary\x07")
            .is_some_and(|(_, rest)| rest.contains(&title))
    })?;

    app.write("cd missing-directory\r")?;
    app.wait_until(|bytes| {
        let screen = screen_text(bytes);
        // Both the submitted command and the shell's error must name the directory.
        screen.matches("missing-directory").count() >= 2
            && screen.matches("tester папка #1%>").count() >= 2
    })?;
    app.write("cd ..\r")?;
    let bytes = app.wait_until(|bytes| {
        settled_prompt_is_visible(bytes) && screen_text(bytes).contains("cd ..")
    })?;
    let raw = String::from_utf8_lossy(&bytes);
    assert_eq!(raw.matches("\x1b]7;").count(), 3);
    assert_eq!(raw.matches(&format!("{prefix}\x1b\\")).count(), 2);
    assert_eq!(raw.matches("\x1b]0;theseus-shell\x1b\\").count(), 2);
    assert_eq!(raw.matches("\x1b[22;0t").count(), 1);
    app.write("/exit\r")?;
    app.wait_until(|bytes| find_bytes(bytes, b"\x1b[23;0t").is_some())?;
    app.wait_for_exit()
}

#[test]
fn redirected_shell_output_excludes_directory_reports() -> io::Result<()> {
    let home = temp_home()?;
    let output = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .env("HOME", &home)
        .env("SHELL", "/bin/sh")
        .args(["cd", "/"])
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert!(find_bytes(&output.stdout, b"\x1b]7;").is_none());
    assert!(find_bytes(&output.stdout, b"\x1b]0;").is_none());
    assert!(find_bytes(&output.stdout, b"\x1b]133;").is_none());
    fs::remove_dir_all(home)
}

#[test]
fn dumb_terminal_runs_commands_without_osc133() -> io::Result<()> {
    let mut app = ApplicationPty::start_dumb()?;
    app.write("echo SIMPLE\\ OUTPUT\r")?;
    let bytes = app.wait_until(|bytes| {
        screen_rows(bytes).iter().any(|row| row == "SIMPLE OUTPUT")
            && settled_prompt_is_visible(bytes)
    })?;
    assert!(find_bytes(&bytes, b"\x1b]133;").is_none());
    assert!(find_bytes(&bytes, b"\x1b]0;").is_none());
    assert!(find_bytes(&bytes, b"\x1b[22;0t").is_none());
    app.exit()
}

#[test]
fn osc133_command_output_selection() -> io::Result<()> {
    let mut app = ApplicationPty::start_ghostty()?;
    let trace = xterm::Trace::default();
    let mut offset = 0;
    for (name, command) in [("returned", "seq 1 10"), ("next", "echo AFTER")] {
        app.write(&format!("{command}\r"))?;
        let bytes = app.wait_until(|bytes| {
            find_bytes(&bytes[offset..], b"\x1b]133;D;0\x07").is_some()
                && bytes.ends_with(b"\x1b[?25h")
                && settled_prompt_is_visible(bytes)
        })?;
        // Ghostty selects by the semantic cells that survive the last paint.
        // Each handoff must restore the original command above its ten rows.
        let frame = String::from_utf8_lossy(&bytes[offset..]);
        let repaint = frame.rsplit_once("\x1b[1;1H\x1b[J").unwrap().1;
        let (_, input) = repaint
            .split_once("\x1b]133;P;k=i\x07")
            .expect("lost prompt on redraw");
        let (_, input) = input
            .split_once("\x1b]133;I\x07")
            .expect("missing input tag");
        let (command, _) = input
            .split_once('\n')
            .expect("input must end before output");
        assert!(command.contains("seq 1 10"));
        assert!(screen_text(&bytes).contains("seq 1 10\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n"));
        offset = bytes.len();
        trace.checkpoint(offset, name);
    }

    trace.resize(offset, 20, 72);
    app.master
        .resize(PtySize {
            rows: 20,
            cols: 72,
            ..SIZE
        })
        .map_err(io::Error::other)?;
    let resized = app.wait_until(|bytes| {
        find_bytes(&bytes[offset..], b"\x1b]133;P;k=i\x07").is_some()
            && bytes.ends_with(b"\x1b[?25h")
    })?;
    let frame = String::from_utf8_lossy(&resized[offset..]);
    assert_eq!(
        frame.matches("\x1b]133;P;k=i\x07").count(),
        3,
        "resize must restore both commands and the idle prompt"
    );
    trace.checkpoint(resized.len(), "resized");
    app.write("seq 101 150\r")?;
    let done = app.wait_until(|bytes| {
        find_bytes(&bytes[resized.len()..], b"\x1b]133;D;0\x07").is_some()
            && bytes.ends_with(b"\x1b[?25h")
    })?;
    trace.checkpoint(done.len(), "history");
    trace.export("osc133-selection", &done)?;
    app.exit()
}

#[test]
fn osc133_follows_commands_not_editor_frames() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let marks = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .split("\x1b]133;")
            .skip(1)
            .filter_map(|part| part.split_once('\x07').map(|(mark, _)| mark.to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(marks(&app.transcript()), ["A", "B"]);
    app.write("echo one")?;
    app.wait_until(|bytes| screen_text(bytes).contains("echo one"))?;
    app.write("\x07")?;
    app.wait_until(|bytes| screen_text(bytes).contains("[agent]"))?;
    app.write("\x07\r")?;
    app.wait_until(|bytes| marks(bytes).len() >= 6 && settled_prompt_is_visible(bytes))?;
    app.write("false\r")?;
    let bytes =
        app.wait_until(|bytes| marks(bytes).len() >= 10 && settled_prompt_is_visible(bytes))?;
    assert_eq!(
        marks(&bytes),
        ["A", "B", "C", "D;0", "A", "B", "C", "D;1", "A", "B"]
    );
    assert!(screen_rows(&bytes).iter().any(|row| row == "one"));
    app.exit()
}

pub(super) fn run_git(repo: &Path, arguments: &[&str]) -> io::Result<()> {
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "git {} failed: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

pub(super) fn git_branch_fixture() -> io::Result<(PathBuf, PathBuf)> {
    let home = temp_home()?;
    let repo = home.join("theseus-shell");
    let pager = home.join("git-branch-pager.sh");
    fs::create_dir_all(&repo)?;
    fs::write(
        &pager,
        "#!/bin/sh\nprintf '\\r\\033[K'\ncat\nprintf '\\r\\033[K'\n",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pager, fs::Permissions::from_mode(0o755))?;
    }
    run_git(&repo, &["init", "-q"])?;
    run_git(&repo, &["config", "user.email", "application@example.test"])?;
    run_git(&repo, &["config", "user.name", "Application Test"])?;
    run_git(&repo, &["config", "color.ui", "always"])?;
    fs::write(repo.join("tracked.txt"), "fixture\n")?;
    run_git(&repo, &["add", "tracked.txt"])?;
    run_git(&repo, &["commit", "-qm", "fixture"])?;
    run_git(&repo, &["branch", "-m", "master"])?;
    run_git(&repo, &["branch", "exps"])?;
    run_git(&repo, &["checkout", "-q", "exps"])?;
    Ok((home, repo))
}

#[test]
fn shell_handoff_preserves_input_sent_in_same_write_as_command_enter() -> io::Result<()> {
    for shell in ["/bin/sh", "/bin/dash", "/bin/bash", "/bin/zsh"]
        .map(Path::new)
        .into_iter()
        .filter(|shell| shell.exists())
    {
        let mut app = ApplicationPty::start_with_shell(
            temp_home()?,
            Path::new(env!("CARGO_MANIFEST_DIR")),
            Some(shell),
        )?;
        for (request, expected) in [
            (
                "read value; printf 'RECEIVED=%s\\n' \"$value\"\rimmediate-stdin\r",
                "RECEIVED=immediate-stdin",
            ),
            (
                "sh -c 'read first; read second; printf \"CHILD=%s/%s\\n\" \"$first\" \"$second\"'\rПривет\rsecond-line\r",
                "CHILD=Привет/second-line",
            ),
        ] {
            app.write(request)?;
            let bytes = app
                .wait_until(|bytes| {
                    screen_rows(bytes).iter().any(|row| row == expected)
                        && settled_prompt_is_visible(bytes)
                })
                .map_err(|error| {
                    io::Error::new(error.kind(), format!("shell {}: {error}", shell.display()))
                })?;
            assert!(!String::from_utf8_lossy(&bytes).contains("__THESEUS_READY_"));
        }
        app.exit()?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn shell_is_ready_before_first_prompt_and_reused_for_commands() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let home = temp_home()?;
    let startup_log = home.join("shell-starts");
    let wrapper = home.join("test-shell");
    fs::write(
        &wrapper,
        "#!/bin/sh\nsleep 0.2\nprintf 'started\\n' >> \"$HOME/shell-starts\"\nexec /bin/sh -i\n",
    )?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;
    let mut shell = ApplicationPty::start_with_shell(
        home,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        Some(&wrapper),
    )?;

    // start_with_shell returns as soon as the initial prompt is visible.
    // Check readiness directly instead of asserting a machine-dependent latency.
    assert_eq!(fs::read_to_string(&startup_log)?, "started\n");
    for marker in ["FIRST_READY", "SECOND_READY"] {
        let offset = shell.transcript_len();
        shell.write(&format!(
            "printf '%s%s\\n' '{}' '{}'\r",
            &marker[..5],
            &marker[5..]
        ))?;
        shell.wait_until(|bytes| {
            find_bytes(bytes.get(offset..).unwrap_or_default(), marker.as_bytes()).is_some()
                && settled_prompt_is_visible(bytes)
        })?;
    }
    assert_eq!(fs::read_to_string(&startup_log)?, "started\n");
    shell.exit()
}

#[test]
fn streamed_shell_output_does_not_move_when_diff_renderer_resumes() -> io::Result<()> {
    let mut shell = ApplicationPty::start()?;
    let offset = shell.transcript_len();

    // The external terminal expands this tab using its native eight-column tab
    // stops. Once the command finishes, the application rebuilds the same visible
    // transcript from VirtualScreen. That hand-off must not move existing text.
    shell.write("printf 'X\\tTAB_RIGHT\\n'\r")?;
    let transcript = shell.wait_until(|bytes| {
        let tail = bytes.get(offset..).unwrap_or_default();
        find_bytes(tail, b"X\tTAB_RIGHT").is_some() && settled_prompt_is_visible(bytes)
    })?;

    let tail = &transcript[offset..];
    let streamed_marker = find_bytes(tail, b"X\tTAB_RIGHT").expect("streamed marker");
    let streamed_marker_end = offset + streamed_marker + b"X\tTAB_RIGHT".len();
    let before_renderer_resumes = &transcript[..streamed_marker_end];
    let (streamed_column, streamed_row) =
        output_marker_column(before_renderer_resumes).expect("marker in streamed terminal state");
    let (settled_column, settled_row) =
        output_marker_column(&transcript).expect("marker in settled diff-rendered state");

    assert_eq!(
        streamed_column, 8,
        "the control state should reproduce the terminal's native tab stop: {streamed_row:?}"
    );
    assert_eq!(
        settled_column, streamed_column,
        "shell output moved while control returned to the diff renderer; before={streamed_row:?}, after={settled_row:?}"
    );

    shell.exit()
}

#[test]
fn git_branch_output_has_no_extra_rows_around_streamed_output() -> io::Result<()> {
    const COMMAND: &str = "git branch";

    let (home, repo) = git_branch_fixture()?;
    let mut shell = ApplicationPty::start_with_home_and_cwd(home, &repo)?;
    let fill_offset = shell.transcript_len();
    shell.write(
        "printf 'FILL01\\nFILL02\\nFILL03\\nFILL04\\nFILL05\\nFILL06\\nFILL07\\nFILL08\\n'\r",
    )?;
    shell.wait_until(|bytes| {
        bytes
            .get(fill_offset..)
            .is_some_and(|tail| find_bytes(tail, b"FILL08").is_some())
            && settled_prompt_is_visible(bytes)
    })?;

    let offset = shell.transcript_len();
    shell.write(&format!("{COMMAND}\r"))?;
    let transcript = shell.wait_until(|bytes| {
        let rows = screen_rows(bytes);
        bytes.get(offset..).is_some_and(|tail| {
            find_bytes(tail, b"exps").is_some() && find_bytes(tail, b"master").is_some()
        }) && rows.iter().any(|row| row.trim() == "* exps")
            && rows.iter().any(|row| row.trim() == "master")
            && settled_prompt_is_visible(bytes)
    })?;
    let tail = &transcript[offset..];
    let streamed_output_end = find_bytes(tail, b"master").expect("streamed branch output");
    let renderer_resume = streamed_output_end
        + find_bytes(&tail[streamed_output_end..], b"\x1b[1;1H\x1b[J")
            .expect("renderer recovery frame after streamed branch output");
    let streamed_rows = terminal_history_rows(&transcript[..offset + renderer_resume]);
    let streamed_command_row = streamed_rows
        .iter()
        .position(|row| row.contains(COMMAND))
        .expect("submitted git branch command in streamed frame");
    let streamed_active_branch_row = streamed_rows
        .iter()
        .position(|row| row.trim() == "* exps")
        .expect("active branch in streamed frame");
    let streamed_master_branch_row = streamed_rows
        .iter()
        .position(|row| row.trim() == "master")
        .expect("master branch in streamed frame");

    assert_eq!(
        [streamed_active_branch_row, streamed_master_branch_row],
        [streamed_command_row + 1, streamed_command_row + 2],
        "streamed git output introduced empty physical rows before the renderer resumed:\n{}",
        streamed_rows.join("\n")
    );

    let settled_rows = screen_rows(&transcript);
    let command_row = settled_rows
        .iter()
        .position(|row| row.contains(COMMAND))
        .expect("submitted git branch command");
    let active_branch_row = settled_rows
        .iter()
        .position(|row| row.trim() == "* exps")
        .expect("active branch output");
    let master_branch_row = settled_rows
        .iter()
        .position(|row| row.trim() == "master")
        .expect("master branch output");
    let next_prompt_row = settled_rows
        .iter()
        .position(|row| row == "tester theseus-shell>")
        .expect("next command prompt");

    assert_eq!(
        [active_branch_row, master_branch_row, next_prompt_row,],
        [command_row + 1, command_row + 2, command_row + 3],
        "settled git output contains empty physical rows:\n{}",
        settled_rows.join("\n")
    );

    shell.exit()
}

#[test]
fn ctrl_c_stops_flooding_output_and_returns_to_the_same_shell() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let trace = xterm::Trace::default();
    app.write("saved=RECOVERED; yes\r")?;
    // Interrupt a real foreground producer only after its output reaches the
    // outer PTY. Do not repeatedly parse the entire growing stream while waiting.
    let started = Instant::now();
    while app.transcript_len() < 96 * 1024 {
        assert!(started.elapsed() < WAIT_TIMEOUT, "yes did not start");
        thread::sleep(Duration::from_millis(1));
    }
    let offset = app.transcript_len();
    app.write("\x03")?;
    let stopped = app.wait_until(|bytes| {
        let tail = &bytes[offset..];
        assert!(
            tail.len() < 256 * 1024,
            "excessive queued output after Ctrl+C: {} bytes",
            tail.len()
        );
        tail.ends_with(b"\x1b[?25h") && settled_prompt_is_visible(tail)
    })?;
    assert!(find_bytes(&stopped[..offset], b"y\r\ny\r\ny\r\n").is_some());
    trace.checkpoint(stopped.len(), "interrupted");
    app.write("printf 'SHELL_%s\\n' \"$saved\"\r")?;
    let done = app.wait_until(|bytes| {
        let tail = &bytes[stopped.len()..];
        tail.ends_with(b"\x1b[?25h")
            && find_bytes(tail, b"SHELL_RECOVERED").is_some()
            && settled_prompt_is_visible(tail)
    })?;
    trace.checkpoint(done.len(), "recovered");
    trace.export("shell-interrupt", &done)?;
    app.exit()
}
