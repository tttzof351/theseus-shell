use super::*;
use unicode_width::UnicodeWidthStr;

fn draft(bytes: &[u8], text: &str) -> bool {
    draft_with_cursor(bytes, text, text)
}

fn draft_with_cursor(bytes: &[u8], text: &str, typed: &str) -> bool {
    let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
    parser.process(bytes);
    let screen = parser.screen();
    let (row, col) = screen.cursor_position();
    let expected = format!("tester theseus-shell> {text}");
    screen
        .rows(0, SIZE.cols)
        .nth(row as usize)
        .is_some_and(|line| {
            line.trim_end() == expected.trim_end()
                && usize::from(col) == "tester theseus-shell> ".width() + typed.width()
        })
}

#[test]
fn shared_history_keeps_both_tabs_and_refreshes_on_first_up() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    let mut first = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    first.keep_home();
    let mut second = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    second.keep_home();
    first.write("echo TAB_ONE")?;
    first.wait_until(|b| draft(b, "echo TAB_ONE"))?;
    run_completed(&mut first, "TAB_ONE")?;
    second.write("echo TAB_TWO")?;
    second.wait_until(|b| draft(b, "echo TAB_TWO"))?;
    run_completed(&mut second, "TAB_TWO")?;
    first.write("draft\x1b[D\x1b[A")?;
    first.wait_until(|b| draft(b, "echo TAB_TWO"))?;
    second.write("/shell\rdraft in second tab")?;
    second.wait_until(|b| screen_text(b).contains("· draft in second tab"))?;
    first.write("\x1b[A")?;
    first.wait_until(|b| draft(b, "echo TAB_ONE"))?;
    first.write("\x1b[B\x1b[B")?;
    first.wait_until(|b| draft_with_cursor(b, "draft", "draf"))?;
    first.write("\x03")?;
    first.exit()?;
    second.write("\x03")?;
    second.exit()?;
    let mut reopened = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    // Both PTYs exited with /exit. Up collapses the two identical entries.
    reopened.write("\x1b[A")?;
    reopened.wait_until(|b| draft(b, "/exit"))?;
    reopened.write("\x1b[A")?;
    reopened.wait_until(|b| screen_text(b).contains("· draft in second tab"))?;
    reopened.write("\x1b[A")?;
    reopened.wait_until(|b| draft(b, "echo TAB_TWO"))?;
    reopened.write("\x1b[A")?;
    reopened.wait_until(|b| draft(b, "echo TAB_ONE"))?;
    reopened.write("\x03")?;
    reopened.exit()
}

#[test]
fn inline_suggestions_follow_cd_while_history_stays_global() -> io::Result<()> {
    let home = temp_home()?;
    // Identical prompt labels must not make two paths share suggestions.
    let cwd = home.join("one/theseus-shell");
    fs::create_dir_all(&cwd)?;
    fs::create_dir_all(home.join("two/theseus-shell"))?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    let trace = xterm::Trace::default();
    app.write("echo BUILD_ONE")?;
    run_completed(&mut app, "BUILD_ONE")?;
    app.write("cd ~/two/theseus-shell\r")?;
    app.wait_until(|b| draft(b, "") && screen_text(b).contains("> cd ~/two/theseus-shell"))?;
    app.write("echo BUILD_")?;
    let empty = app.wait_until(|b| draft(b, "echo BUILD_"))?;
    trace.checkpoint(empty.len(), "empty");
    app.write("\x12")?;
    app.wait_until(|b| screen_text(b).contains("> [shell] echo BUILD_ONE"))?;
    app.write("\x1b")?;
    app.wait_until(|b| draft(b, "echo BUILD_"))?;
    app.write("TWO")?;
    run_completed(&mut app, "BUILD_TWO")?;
    app.write("echo BUILD_")?;
    let second = app.wait_until(|b| draft_with_cursor(b, "echo BUILD_TWO", "echo BUILD_"))?;
    trace.checkpoint(second.len(), "second");
    app.write("\x03cd ~/one/theseus-shell\r")?;
    app.wait_until(|b| draft(b, "") && screen_text(b).contains("> cd ~/one/theseus-shell"))?;
    app.write("echo BUILD_")?;
    let first = app.wait_until(|b| draft_with_cursor(b, "echo BUILD_ONE", "echo BUILD_"))?;
    trace.checkpoint(first.len(), "first");
    trace.export("inline-suggestion-cwd", &first)?;
    app.write("\x03")?;
    app.exit()
}

#[test]
fn inline_suggestion_only_executes_accepted_text() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    let trace = xterm::Trace::default();
    let full = "echo FIRST 目录 LAST";
    app.write(full)?;
    app.wait_until(|b| draft(b, full))?;
    run_completed(&mut app, "FIRST 目录 LAST")?;
    app.write("\x0cecho FI")?;
    let preview = app.wait_until(|b| draft_with_cursor(b, full, "echo FI"))?;
    trace.checkpoint(preview.len(), "preview");
    app.write("\x1b[1;3C")?;
    let word = app.wait_until(|b| draft_with_cursor(b, full, "echo FIRST"))?;
    trace.checkpoint(word.len(), "word");
    let partial = run_completed(&mut app, "FIRST")?;
    assert_eq!(
        history_entries(&app.home)?.last().unwrap()["text"],
        "echo FIRST"
    );
    trace.checkpoint(partial.len(), "partial");
    app.write("echo FIRST ")?;
    app.wait_until(|b| draft_with_cursor(b, full, "echo FIRST "))?;
    app.write("\x1b")?;
    let hidden = app.wait_until(|b| draft(b, "echo FIRST "))?;
    trace.checkpoint(hidden.len(), "hidden");
    app.write("目")?;
    app.wait_until(|b| draft_with_cursor(b, full, "echo FIRST 目"))?;
    app.write("\x1b[C")?;
    let accepted = app.wait_until(|b| draft(b, full))?;
    trace.checkpoint(accepted.len(), "accepted");
    let done = run_completed(&mut app, "FIRST 目录 LAST")?;
    trace.checkpoint(done.len(), "done");
    trace.export("inline-suggestion", &done)?;
    app.exit()
}

#[test]
fn long_inline_suggestion_reflows_without_leaking_into_scrollback() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    // Seed a separate terminal so any suggested character in this terminal's
    // scrollback is a leak, not the original command or its output.
    let typed = "echo RUN";
    let suffix = format!("Ж目录{}終", "абвгдежз".repeat(10));
    let mut seed = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    seed.keep_home();
    seed.write(&format!("{typed}{suffix}\r"))?;
    seed.wait_until(|b| draft(b, "") && screen_text(b).contains('終'))?;
    seed.exit()?;

    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    let trace = xterm::Trace::default();
    app.write("seq 1 50")?;
    run_completed(&mut app, "50")?;
    app.write(typed)?;
    let prefix = format!("tester theseus-shell> {typed}");
    let expected = format!("{prefix}{suffix}");
    let mut resizes = Vec::new();
    let preview = |bytes: &[u8], resizes: &[(usize, u16)], rows: usize| {
        let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
        let mut start = 0;
        for &(offset, cols) in resizes {
            parser.process(&bytes[start..offset]);
            parser.screen_mut().set_size(SIZE.rows, cols);
            start = offset;
        }
        parser.process(&bytes[start..]);
        let screen = parser.screen();
        let (row, col) = screen.cursor_position();
        !screen.hide_cursor()
            && usize::from(col) == prefix.width()
            && screen
                .rows(0, screen.size().1)
                .skip(row.into())
                .take(rows)
                .collect::<String>()
                == expected
    };
    let mut frame = app.wait_until(|b| preview(b, &resizes, 2))?;
    trace.checkpoint(frame.len(), "preview");
    for (name, cols, rows) in [("narrow", 32, 4), ("wide", 80, 2)] {
        let offset = frame.len();
        trace.resize(offset, SIZE.rows, cols);
        resizes.push((offset, cols));
        app.master
            .resize(PtySize { cols, ..SIZE })
            .map_err(io::Error::other)?;
        frame = app.wait_until(|b| b.len() > offset && preview(b, &resizes, rows))?;
        trace.checkpoint(frame.len(), name);
    }
    app.write("\x1b")?;
    let hidden = app.wait_until(|b| draft(b, typed) && !screen_text(b).contains('終'))?;
    trace.checkpoint(hidden.len(), "hidden");
    app.write("\x7fN")?;
    let restored = app.wait_until(|b| preview(b, &resizes, 2))?;
    trace.checkpoint(restored.len(), "restored");
    let done = run_completed(&mut app, "RUN")?;
    assert_eq!(history_entries(&app.home)?.last().unwrap()["text"], typed);
    trace.checkpoint(done.len(), "submitted");
    app.write("seq 101 150")?;
    let scrolled = run_completed(&mut app, "150")?;
    trace.checkpoint(scrolled.len(), "scrolled");
    trace.export("inline-suggestion-resize", &scrolled)?;
    app.exit()
}

fn run_completed(app: &mut ApplicationPty, marker: &str) -> io::Result<Vec<u8>> {
    app.write("\r")?;
    app.wait_until(|b| draft(b, "") && screen_rows(b).iter().any(|line| line == marker))
}

#[test]
fn tab_completes_and_executes_escaped_and_quoted_paths() -> io::Result<()> {
    for shell in ["/bin/sh", "/bin/dash", "/bin/bash", "/bin/zsh"]
        .map(Path::new)
        .into_iter()
        .filter(|p| p.exists())
    {
        let home = temp_home()?;
        let cwd = home.join("theseus-shell");
        fs::create_dir_all(cwd.join("My Documents"))?;
        fs::write(cwd.join("My Documents/My File.txt"), "ESCAPED_OK\n")?;
        fs::create_dir_all(cwd.join("Мои документы"))?;
        fs::write(cwd.join("Мои документы/Файл 1.txt"), "SINGLE_QUOTED_OK\n")?;
        fs::write(cwd.join("Мои документы/Файл 2.txt"), "DOUBLE_QUOTED_OK\n")?;
        let mut app = ApplicationPty::start_with_shell(home, &cwd, Some(shell))?;

        app.write("cat My\t")?;
        app.wait_until(|b| draft(b, r"cat My\ Documents/"))?;
        app.write("My\t")?;
        app.wait_until(|b| draft(b, r"cat My\ Documents/My\ File.txt"))?;
        run_completed(&mut app, "ESCAPED_OK")?;

        app.write("cat 'Мои документы/Файл 1'\t")?;
        app.wait_until(|b| draft(b, "cat 'Мои документы/Файл 1.txt'"))?;
        run_completed(&mut app, "SINGLE_QUOTED_OK")?;

        app.write("cat \"Мо\t")?;
        app.wait_until(|b| draft(b, "cat \"Мои документы/"))?;
        app.write("Файл 2\t")?;
        app.wait_until(|b| draft(b, "cat \"Мои документы/Файл 2.txt"))?;
        app.write("\"")?;
        run_completed(&mut app, "DOUBLE_QUOTED_OK")?;
        app.exit()?;
    }
    Ok(())
}

#[test]
fn tab_filters_unicode_paths_and_executes_the_selected_file() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(cwd.join("Мои документы"))?;
    fs::write(cwd.join("Мои документы/Первый файл.txt"), "FIRST_OK\n")?;
    fs::write(cwd.join("Мои документы/Второй файл.txt"), "SECOND_OK\n")?;
    fs::create_dir_all(cwd.join("📁 Projects/测试目录"))?;
    fs::write(cwd.join("📁 Projects/测试目录/資料 1.txt"), "WIDE_OK\n")?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    let trace = xterm::Trace::default();

    app.write("cat Мо\t")?;
    app.wait_until(|b| draft(b, r"cat Мои\ документы/"))?;
    app.write("\t")?;
    let menu = app.wait_until(|b| {
        let text = screen_text(b);
        draft(b, r"cat Мои\ документы/")
            && text.contains("> Мои документы/Второй файл.txt")
            && text.contains("  Мои документы/Первый файл.txt")
    })?;
    trace.checkpoint(menu.len(), "menu");
    app.write("П")?;
    let filtered = app.wait_until(|b| {
        let text = screen_text(b);
        draft(b, r"cat Мои\ документы/П")
            && text.contains("> Мои документы/Первый файл.txt")
            && !text.contains("Второй файл.txt")
    })?;
    trace.checkpoint(filtered.len(), "filtered");
    app.write("\t")?;
    let accepted = app.wait_until(|b| {
        draft(b, r"cat Мои\ документы/Первый\ файл.txt")
            && !screen_text(b).contains("Мои документы/")
    })?;
    trace.checkpoint(accepted.len(), "accepted");
    let output = run_completed(&mut app, "FIRST_OK")?;
    assert!(!screen_text(&output).contains("SECOND_OK"));

    app.write("cat 📁\t")?;
    let emoji = app.wait_until(|b| draft(b, r"cat 📁\ Projects/"))?;
    trace.checkpoint(emoji.len(), "emoji");
    app.write("测\t")?;
    app.wait_until(|b| draft(b, r"cat 📁\ Projects/测试目录/"))?;
    app.write("資\t")?;
    let wide = app.wait_until(|b| draft(b, r"cat 📁\ Projects/测试目录/資料\ 1.txt"))?;
    trace.checkpoint(wide.len(), "wide");
    let done = run_completed(&mut app, "WIDE_OK")?;
    trace.checkpoint(done.len(), "done");
    trace.export("completion-paths", &done)?;
    app.exit()
}

#[test]
fn tab_accepts_the_only_remaining_directory_after_filtering() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(cwd.join("docs"))?;
    fs::create_dir_all(cwd.join("drafts/nested"))?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    let trace = xterm::Trace::default();

    app.write("ls dr\t")?;
    let direct = app.wait_until(|b| draft(b, "ls drafts/"))?;
    trace.checkpoint(direct.len(), "direct");
    app.write("\x03ls d\t")?;
    app.wait_until(|b| {
        let text = screen_text(b);
        draft(b, "ls d") && text.contains("> docs/") && text.contains("  drafts/")
    })?;
    app.write("r")?;
    let filtered = app.wait_until(|b| {
        let text = screen_text(b);
        draft(b, "ls dr") && text.contains("> drafts/") && !text.contains("docs/")
    })?;
    trace.checkpoint(filtered.len(), "filtered");
    app.write("\t")?;
    let accepted =
        app.wait_until(|b| draft(b, "ls drafts/") && !screen_text(b).contains("> drafts/"))?;
    trace.checkpoint(accepted.len(), "accepted");
    app.write("\t")?;
    let nested = app.wait_until(|b| draft(b, "ls drafts/nested/"))?;
    trace.checkpoint(nested.len(), "nested");
    trace.export("completion-filter", &nested)?;
    app.write("\x03")?;
    app.exit()
}

#[test]
fn completion_menu_select_cancel_and_override() -> io::Result<()> {
    let home = temp_home()?;
    let root = home.join(".theseus/completions");
    fs::create_dir_all(&root)?;
    fs::write(
        root.join("cargo.json"),
        r#"{"name":"cargo","subcommands":[{"name":"custom-build"}]}"#,
    )?;
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    // Fill the viewport independently of the platform-specific startup tips.
    app.write("i=0; while [ $i -lt 28 ]; do echo ROW_$i; i=$((i+1)); done\r")?;
    app.wait_until(|b| draft(b, "") && screen_text(b).contains("ROW_27"))?;
    let trace = xterm::Trace::default();
    app.write("git che\t")?;
    let menu = app.wait_until(|b| {
        draft(b, "git che")
            && screen_text(b).contains("> checkout")
            && screen_text(b).contains("cherry-pick")
    })?;
    trace.checkpoint(menu.len(), "menu");
    app.write("\x1b[Z")?;
    app.wait_until(|b| screen_text(b).contains("> cherry-pick"))?;
    app.write("\x1b")?;
    let cancelled =
        app.wait_until(|b| draft(b, "git che") && !screen_text(b).contains("cherry-pick"))?;
    trace.checkpoint(cancelled.len(), "cancelled");
    app.write("\t")?;
    app.wait_until(|b| screen_text(b).contains("> checkout"))?;
    app.write("\x1b[B\r")?;
    let accepted = app.wait_until(|b| {
        draft(b, "git cherry-pick") && !screen_text(b).contains("Switch branches")
    })?;
    trace.checkpoint(accepted.len(), "accepted");
    app.write("\x03cargo cu\t")?;
    let custom = app.wait_until(|b| draft(b, "cargo custom-build"))?;
    trace.checkpoint(custom.len(), "custom");
    trace.export("completion", &custom)?;
    app.write("\x03")?;
    app.exit()
}

#[test]
fn completion_tracks_live_path_and_shell_names_without_running_the_draft() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for shell in ["/bin/sh", "/bin/dash", "/bin/bash", "/bin/zsh"]
        .map(Path::new)
        .into_iter()
        .filter(|p| p.exists())
    {
        let home = temp_home()?;
        let cwd = home.join("theseus-shell");
        fs::create_dir_all(cwd.join("bin"))?;
        fs::write(cwd.join("bin/zzpathcmd"), "#!/bin/sh\necho LIVE_PATH_OK\n")?;
        fs::set_permissions(cwd.join("bin/zzpathcmd"), fs::Permissions::from_mode(0o755))?;
        fs::write(cwd.join("bin/zzpathfile"), "")?;
        let mut app = ApplicationPty::start_with_shell(home, &cwd, Some(shell))?;
        app.write("export PATH=\"$PWD/bin:$PATH\"; printf 'SET_%s\\n' OK\r")?;
        app.wait_until(|b| draft(b, "") && screen_text(b).contains("SET_OK"))?;
        app.write("zzpath\t")?;
        app.wait_until(|b| draft(b, "zzpathcmd"))?;
        app.write(" hello\r")?;
        app.wait_until(|b| draft(b, "") && screen_text(b).contains("LIVE_PATH_OK"))?;
        if matches!(shell.to_str(), Some("/bin/bash" | "/bin/zsh")) {
            app.write("zzfunc() { echo FUNC_\"$1\"; }; alias zzalias=zzfunc\r")?;
            app.wait_until(|b| draft(b, "") && screen_text(b).contains("zzalias=zzfunc"))?;
            app.write("zzfu\t")?;
            app.wait_until(|b| draft(b, "zzfunc"))?;
            app.write("\x03zzal\t")?;
            app.wait_until(|b| draft(b, "zzalias"))?;
            app.write(" hello\r")?;
            app.wait_until(|b| draft(b, "") && screen_text(b).contains("FUNC_hello"))?;
        }
        app.write("touch forbidden && cargo bu\t")?;
        let bytes = app.wait_until(|b| draft(b, "touch forbidden && cargo build"))?;
        assert!(!cwd.join("forbidden").exists());
        assert!(!screen_text(&bytes).contains("compgen"));
        let history = serde_json::to_string(&history_entries(&app.home)?)?;
        assert!(!history.contains("compgen") && !history.contains("forbidden"));
        app.write("\x03")?;
        app.exit()?;
    }
    Ok(())
}

#[test]
fn completion_uses_real_branches_after_rename_and_cd() -> io::Result<()> {
    let (home, repo) = shell::git_branch_fixture()?;
    shell::run_git(&repo, &["branch", "feat-alpha"])?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &repo)?;
    app.write("git checkout feat\t")?;
    app.wait_until(|b| draft(b, "git checkout feat-alpha"))?;
    shell::run_git(&repo, &["branch", "-m", "feat-alpha", "feat-beta"])?;
    app.write("\x03git switch feat\t")?;
    app.wait_until(|b| draft(b, "git switch feat-beta"))?;
    fs::create_dir(repo.join("nested"))?;
    fs::write(repo.join("nested/feat-file"), "")?;
    app.write("\x03cd nested\r")?;
    app.wait_until(|b| screen_text(b).contains("tester nested>"))?;
    app.write("git checkout -- feat\t")?;
    app.wait_until(|b| screen_text(b).contains("tester nested> git checkout -- feat-file"))?;
    app.write("\x03")?;
    app.exit()
}

#[test]
fn completion_custom_config_and_edit_during_lookup() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    fs::write(cwd.join("late-result"), "")?;
    let config_path = cwd.join("custom.json");
    theseus::agent::AgentConfig::load_or_create_at(&config_path)?;
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&config_path)?)?;
    config["shell_settings"]["completion"] =
        serde_json::json!({"spec_dirs":["~/specs"],"max_visible_items":1});
    fs::write(config_path, serde_json::to_vec(&config)?)?;
    fs::create_dir(home.join("specs"))?;
    fs::write(
        home.join("specs/demo.json"),
        r#"{"name":"demo","options":[{"name":["-e","--env"],"args":{"suggestions":["staging","stable"]}}]}"#,
    )?;
    let mut app = ApplicationPty::start_with_args(home, &cwd, None, &["--config", "custom.json"])?;
    app.write("demo --env s\t")?;
    let menu =
        app.wait_until(|b| draft(b, "demo --env sta") && screen_text(b).contains("> stable"))?;
    assert!(!screen_text(&menu).contains("staging"));
    app.write("\t\r")?;
    app.wait_until(|b| draft(b, "demo --env staging"))?;
    // Input in the same batch as Tab must invalidate the outstanding result.
    app.write("\x03echo git checkout late\tEDIT\r")?;
    app.wait_until(|b| screen_text(b).contains("git checkout lateEDIT") && draft(b, ""))?;
    app.write("/shell\r")?;
    app.wait_until(|b| screen_text(b).contains("on a new line to run"))?;
    app.write("echo first\rcargo bu\t")?;
    app.wait_until(|b| screen_text(b).contains("· cargo build"))?;
    app.write("\x03")?;
    app.exit()
}

#[test]
fn disabled_suggestions_do_not_consume_right_or_disable_tab() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(cwd.join("drafts"))?;
    let path = cwd.join("custom.json");
    theseus::agent::AgentConfig::load_or_create_at(&path)?;
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["shell_settings"]["autosuggestions"] = false.into();
    fs::write(path, serde_json::to_vec(&config)?)?;
    let mut app = ApplicationPty::start_with_args(home, &cwd, None, &["--config", "custom.json"])?;
    app.write("echo DISABLED_MARKER")?;
    app.wait_until(|b| draft(b, "echo DISABLED_MARKER"))?;
    run_completed(&mut app, "DISABLED_MARKER")?;
    app.write("echo DIS\x1b[C")?;
    app.wait_until(|b| draft(b, "echo DIS"))?;
    run_completed(&mut app, "DIS")?;
    app.write("ls dr\t")?;
    app.wait_until(|b| draft(b, "ls drafts/"))?;
    app.write("\x03")?;
    app.exit()
}

#[test]
fn interrupted_multiline_draft_survives_restart() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    app.keep_home();
    app.write("/ask\r\x1b[200~first line\nsecond line\x1b[201~")?;
    app.wait_until(|b| screen_text(b).contains("· second line"))?;
    app.child.kill()?;
    app.child.wait()?;
    drop(app);
    let mut reopened = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    reopened.write("\x1b[A")?;
    reopened.wait_until(|b| screen_text(b).contains("· first line\n· second line"))?;
    reopened.write("\x1b[B")?;
    reopened.wait_until(|b| draft(b, ""))?;
    reopened.exit()
}

#[test]
fn history_search_restores_cursor_and_inserts_without_executing() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let trace = xterm::Trace::default();
    app.write("echo SEARCH_ONE\r")?;
    app.wait_until(|b| draft(b, "") && screen_rows(b).iter().any(|line| line == "SEARCH_ONE"))?;
    app.write("echo SEARCH_TWO")?;
    run_completed(&mut app, "SEARCH_TWO")?;
    app.write("\x0cecho SE\x1b[D\x12")?;
    let menu = app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("Search: echo SE")
            && s.contains("> [shell] echo SEARCH_TWO")
            && s.contains("Enter: insert")
    })?;
    trace.checkpoint(menu.len(), "menu");
    app.write("zzzz\r")?;
    app.wait_until(|b| screen_text(b).contains("No matches"))?;
    app.write("\x1b")?;
    let cancelled = app.wait_until(|b| draft_with_cursor(b, "echo SE", "echo S"))?;
    trace.checkpoint(cancelled.len(), "cancelled");
    app.write("\x03/history SEARCH\r")?;
    app.wait_until(|b| screen_text(b).contains("Search: SEARCH"))?;
    app.write("\x12")?;
    let selected = app.wait_until(|b| screen_text(b).contains("> [shell] echo SEARCH_ONE"))?;
    trace.checkpoint(selected.len(), "selected");
    app.write("\r")?;
    let inserted = app.wait_until(|b| draft(b, "echo SEARCH_ONE"))?;
    trace.checkpoint(inserted.len(), "inserted");
    assert_eq!(history_entries(&app.home)?.len(), 2);
    app.write("_EDIT")?;
    let done = run_completed(&mut app, "SEARCH_ONE_EDIT")?;
    trace.checkpoint(done.len(), "done");
    trace.export("history-search", &done)?;
    app.exit()
}

#[test]
fn history_search_filters_multiline_modes_and_restores_the_full_text() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    for (command, text) in [("/ask", "вопрос\nЁжик"), ("/shell", "echo один\necho два")]
    {
        app.write(&format!("{command}\r\x1b[200~{text}\x1b[201~"))?;
        app.wait_until(|b| {
            screen_text(b).contains(&format!("· {}", text.lines().last().unwrap()))
        })?;
        app.write("\x03")?;
        app.wait_until(settled_prompt_is_visible)?;
    }
    app.write("\x0c/history\r")?;
    app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("> [shell] echo один ↵ echo два") && s.contains("[agent] вопрос ↵ Ёжик")
    })?;
    app.write("\x1b[200~ёжИК\x1b[201~")?;
    app.wait_until(|b| screen_text(b).contains("> [agent] вопрос"))?;
    app.write("\r!\x12")?;
    app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("Agent history")
            && s.contains("Search: вопрос Ёжик!")
            && s.contains("No matches")
    })?;
    app.write("\x15")?;
    app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("> [agent] вопрос") && !s.contains("[shell]") && !s.contains("Ёжик!")
    })?;
    app.write("\x03")?;
    app.wait_until(|b| screen_text(b).contains("· вопрос\n· Ёжик!"))?;
    app.write("\x03")?;
    app.wait_until(settled_prompt_is_visible)?;
    app.write("/shell\r\x12")?;
    app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("Shell history") && s.contains("> [shell] echo один") && !s.contains("[agent]")
    })?;
    app.write("\r!\r/end\r")?;
    app.wait_until(|b| settled_prompt_is_visible(b) && screen_text(b).contains("один\nдва!"))?;
    let entries = history_entries(&app.home)?;
    assert_eq!(entries.last().unwrap()["text"], "echo один\necho два!");
    assert_eq!(entries.last().unwrap()["mode"], "multi_line_shell");
    app.exit()
}

#[test]
fn history_search_refreshes_across_tabs_beyond_arrow_limit_and_excludes_live_drafts()
-> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    let mut first = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    first.keep_home();
    let db = rusqlite::Connection::open(home.join(".theseus/persist/persist.sqlite3")).unwrap();
    db.execute_batch("WITH RECURSIVE seq(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM seq WHERE n<1050)
                      INSERT INTO history(command,kind,mode) SELECT 'echo OLD_'||n,'shell','single_line' FROM seq;").unwrap();
    drop(db);
    let mut second = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    second.write("echo TAB_SHARED")?;
    run_completed(&mut second, "TAB_SHARED")?;
    second.write("/ask\rTAB_PRIVATE")?;
    second.wait_until(|b| screen_text(b).contains("· TAB_PRIVATE"))?;
    first.write("\x12TAB_")?;
    first.wait_until(|b| {
        let s = screen_text(b);
        s.contains("Search: TAB_")
            && s.contains("> [shell] echo TAB_SHARED")
            && !s.contains("TAB_PRIVATE")
    })?;
    first.write("\x15OLD_0")?;
    first.wait_until(|b| screen_text(b).contains("> [shell] echo OLD_0"))?;
    first.write("\r")?;
    first.wait_until(|b| draft(b, "echo OLD_0"))?;
    first.write("\x03")?;
    first.exit()?;
    second.write("\x03")?;
    second.exit()
}

#[test]
fn editing_shortcuts_cut_yank_and_undo_without_leaking_drafts() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let trace = xterm::Trace::default();
    app.write("\x0cecho путь/猫\x01")?;
    app.wait_until(|b| draft_with_cursor(b, "echo путь/猫", ""))?;
    app.write("\x05\x17")?;
    let cut = app.wait_until(|b| draft(b, "echo путь/"))?;
    trace.checkpoint(cut.len(), "cut");
    app.write("\x19\x1b[D\x15")?;
    app.wait_until(|b| draft_with_cursor(b, "猫", ""))?;
    app.write("\x19\x0b")?;
    app.wait_until(|b| draft(b, "echo путь/"))?;
    app.write("\x1f")?;
    let undone = app.wait_until(|b| draft_with_cursor(b, "echo путь/猫", "echo путь/"))?;
    trace.checkpoint(undone.len(), "undone");
    app.write("\x1b[200~TEMP\nDRAFT\x1b[201~")?;
    app.wait_until(|b| screen_text(b).contains("· DRAFT猫"))?;
    app.write("\x1f")?;
    let restored = app.wait_until(|b| draft_with_cursor(b, "echo путь/猫", "echo путь/"))?;
    trace.checkpoint(restored.len(), "restored");
    let done = run_completed(&mut app, "путь/猫")?;
    trace.checkpoint(done.len(), "done");
    trace.export("editing-shortcuts", &done)?;
    assert_eq!(
        history_entries(&app.home)?.last().unwrap()["text"],
        "echo путь/猫"
    );
    app.exit()
}

#[test]
fn undo_reverts_tab_and_each_inline_acceptance_in_one_step() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(cwd.join("Мои документы"))?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    app.write("echo Мо\t")?;
    app.wait_until(|b| draft(b, r"echo Мои\ документы/"))?;
    app.write("\x1f")?;
    app.wait_until(|b| draft(b, "echo Мо"))?;
    app.write("ре синее")?;
    run_completed(&mut app, "Море синее")?;
    app.write("echo М\x1b[1;3C\x1b[C")?;
    app.wait_until(|b| draft(b, "echo Море синее"))?;
    app.write("\x1f")?;
    app.wait_until(|b| draft(b, "echo Море"))?;
    app.write("\x1f")?;
    app.wait_until(|b| draft(b, "echo М"))?;
    run_completed(&mut app, "М")?;
    app.exit()
}

#[test]
fn alt_dot_inserts_raw_shell_argument_at_cursor_and_undo_restores_draft() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let trace = xterm::Trace::default();
    app.write("echo 'Мои файлы/猫'")?;
    run_completed(&mut app, "Мои файлы/猫")?;
    app.write("/help\r")?;
    app.wait_until(settled_prompt_is_visible)?;
    app.write("/shell\recho NEVER_RUN\x03")?;
    app.wait_until(|b| screen_text(b).contains("Shell cancelled."))?;
    app.write("\x0cecho !\x1b[D\x1b.")?;
    let inserted =
        app.wait_until(|b| draft_with_cursor(b, "echo 'Мои файлы/猫'!", "echo 'Мои файлы/猫'"))?;
    trace.checkpoint(inserted.len(), "inserted");
    app.write("\x1f")?;
    let undone = app.wait_until(|b| draft_with_cursor(b, "echo !", "echo "))?;
    trace.checkpoint(undone.len(), "undone");
    app.write("\x1b[46;3u")?;
    app.wait_until(|b| draft_with_cursor(b, "echo 'Мои файлы/猫'!", "echo 'Мои файлы/猫'"))?;
    let done = run_completed(&mut app, "Мои файлы/猫!")?;
    trace.checkpoint(done.len(), "done");
    trace.export("last-argument", &done)?;
    app.exit()
}

#[test]
fn alt_dot_cycles_submitted_commands_without_evaluating_substitutions() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    app.keep_home();
    app.write("echo My\\ Folder")?;
    run_completed(&mut app, "My Folder")?;
    // The shell short-circuits this command. Recalling its argument must
    // leave the file absent even if the editor contains a runnable command.
    app.write("echo SAFE || echo $(touch ALT_DOT_RAN)")?;
    run_completed(&mut app, "SAFE")?;
    let mut other = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    other.write("echo OTHER_TAB")?;
    run_completed(&mut other, "OTHER_TAB")?;
    app.write("cat \x1b.")?;
    app.wait_until(|b| draft(b, "cat $(touch ALT_DOT_RAN)"))?;
    assert!(!cwd.join("ALT_DOT_RAN").exists());
    app.write("\x1b.")?;
    app.wait_until(|b| draft(b, r"cat My\ Folder"))?;
    app.write("\x1b.")?;
    app.wait_until(|b| draft(b, "cat OTHER_TAB"))?;
    app.write("\x1f")?;
    app.wait_until(|b| draft(b, "cat "))?;
    app.write("\x03/shell\recho \x1b.\x1b.")?;
    app.wait_until(|b| screen_text(b).contains(r"· echo My\ Folder"))?;
    app.write("\r/end\r")?;
    app.wait_until(|b| {
        settled_prompt_is_visible(b) && screen_rows(b).iter().any(|line| line == "My Folder")
    })?;
    app.write("/ask\rExplain \x1b.")?;
    app.wait_until(|b| screen_text(b).contains(r"· Explain My\ Folder"))?;
    assert!(!cwd.join("ALT_DOT_RAN").exists());
    app.write("\x03")?;
    app.exit()?;
    other.exit()
}

#[test]
fn contextual_tab_filters_scripts_and_runs_only_the_chosen_argument() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(home.join(".ssh"))?;
    fs::create_dir(&cwd)?;
    fs::write(
        home.join(".ssh/config"),
        "Host my-dev test-prod *.org !excluded\n   HostName hidden.example\n",
    )?;
    fs::write(
        cwd.join("package.json"),
        r#"{"scripts":{"build:dev":"touch forbidden","build:prod":"touch forbidden","тест 1":"touch forbidden"}}"#,
    )?;
    fs::write(
        cwd.join("Makefile"),
        "release-debug: $(shell touch forbidden)\n\ttouch forbidden\n",
    )?;
    fs::write(
        cwd.join("compose.yaml"),
        "services:\n  postgres-dev:\n    image: postgres\n",
    )?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    let trace = xterm::Trace::default();
    app.write("npm() { echo SCRIPT_\"$2\"; }; echo FIXTURE_OK\r")?;
    app.wait_until(|b| draft(b, "") && screen_rows(b).iter().any(|s| s == "FIXTURE_OK"))?;
    app.write("\x0cnpm run bu\t")?;
    let menu = app.wait_until(|b| {
        draft(b, "npm run build:")
            && screen_text(b).contains("> build:dev")
            && screen_text(b).contains("build:prod")
    })?;
    trace.checkpoint(menu.len(), "scripts");
    app.write("p\t")?;
    let chosen = app
        .wait_until(|b| draft(b, "npm run build:prod") && !screen_text(b).contains("build:dev"))?;
    trace.checkpoint(chosen.len(), "chosen");
    let done = run_completed(&mut app, "SCRIPT_build:prod")?;
    trace.checkpoint(done.len(), "done");
    app.write("npm run т\t")?;
    app.wait_until(|b| draft(b, r"npm run тест\ 1"))?;
    run_completed(&mut app, "SCRIPT_тест 1")?;
    app.write("ssh -p 22 alice@my-\t")?;
    app.wait_until(|b| draft(b, "ssh -p 22 alice@my-dev"))?;
    app.write("\x03docker compose logs post\t")?;
    app.wait_until(|b| draft(b, "docker compose logs postgres-dev"))?;
    app.write("\x03make rdbg\t")?;
    let fuzzy = app.wait_until(|b| draft(b, "make release-debug"))?;
    trace.checkpoint(fuzzy.len(), "fuzzy");
    trace.export("completion-context", &fuzzy)?;
    assert!(!cwd.join("forbidden").exists());
    app.write("\x03")?;
    app.exit()
}

#[test]
fn tab_completes_live_export_names_without_values_or_losing_shell_expansion() -> io::Result<()> {
    for shell in ["/bin/sh", "/bin/dash", "/bin/bash", "/bin/zsh"]
        .map(Path::new)
        .into_iter()
        .filter(|s| s.exists())
    {
        let home = temp_home()?;
        let cwd = home.join("theseus-shell");
        fs::create_dir(&cwd)?;
        let mut app = ApplicationPty::start_with_shell(home, &cwd, Some(shell))?;
        app.write("export ZZ_TEST_ONE=secret_'value' ZZ_TEST_TWO=other; echo READY\r")?;
        app.wait_until(|b| draft(b, "") && screen_rows(b).iter().any(|s| s == "READY"))?;
        app.write("\x0cecho $ZZ_T\t")?;
        let menu = app
            .wait_until(|b| draft(b, "echo $ZZ_TEST_") && screen_text(b).contains("ZZ_TEST_TWO"))?;
        assert!(!screen_text(&menu).contains("secret_value"));
        app.write("O\t")?;
        app.wait_until(|b| draft(b, "echo $ZZ_TEST_ONE"))?;
        run_completed(&mut app, "secret_value")?;
        app.write("unset ZZ_TEST_ONE; echo UNSET_OK\r")?;
        app.wait_until(|b| draft(b, "") && screen_rows(b).iter().any(|s| s == "UNSET_OK"))?;
        app.write("echo \"prefix-${ZZ_T\t")?;
        app.wait_until(|b| draft(b, "echo \"prefix-${ZZ_TEST_TWO}"))?;
        app.write("\"")?;
        run_completed(&mut app, "prefix-other")?;
        app.exit()?;
    }
    Ok(())
}

#[test]
fn dynamic_tab_uses_fixed_commands_and_scopes_cache_to_namespace() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    let bin = home.join("bin");
    fs::create_dir(&bin)?;
    fs::create_dir(&cwd)?;
    let config_path = cwd.join("custom.json");
    theseus::agent::AgentConfig::load_or_create_at(&config_path)?;
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&config_path)?)?;
    config["shell_settings"]["completion"] = serde_json::json!({"docker":true,"kubectl":true});
    fs::write(config_path, serde_json::to_vec(&config)?)?;
    for cmd in ["ps", "docker", "kubectl"] {
        let path = bin.join(cmd);
        fs::write(
            &path,
            r#"#!/bin/sh
echo "$*" >> "$HOME/calls"
case "$*" in
    'ps -a --format {{.Names}}') echo api-container ;;
    'image ls --format {{.Repository}}:{{.Tag}}') echo example/api:latest ;;
    '-A -o pid= -o comm=') printf '  1240 server\n  1250 worker\n' ;;
    'get namespaces --request-timeout=1s -o name') echo namespace/staging ;;
    'get pods --request-timeout=1s -o name --namespace=staging') echo pod/api-staging ;;
    'get pods --request-timeout=1s -o name') echo pod/api-default ;;
    'get deployments --request-timeout=1s -o name') echo deployment.apps/web-app ;;
    *) exit 1 ;;
esac
"#,
        )?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let path =
        std::env::join_paths([bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")]).unwrap();
    let mut app = ApplicationPty::start_with_path(
        home,
        &cwd,
        None,
        &["--config", "custom.json"],
        Some(&path),
    )?;
    for (input, output) in [
        ("docker logs api", "docker logs api-container"),
        ("docker exec api-", "docker exec api-container"),
        ("docker run ex", "docker run example/api:latest"),
        ("kubectl get pods -n sta", "kubectl get pods -n staging"),
        (
            "kubectl -n staging get pods ap",
            "kubectl -n staging get pods api-staging",
        ),
        ("kubectl logs ap", "kubectl logs api-default"),
        (
            "kubectl describe deployment we",
            "kubectl describe deployment web-app",
        ),
    ] {
        app.write(&format!("{input}\t"))?;
        app.wait_until(|b| draft(b, output))?;
        app.write("\x03")?;
    }
    app.write("kill -9 12\t")?;
    app.wait_until(|b| {
        draft(b, "kill -9 12")
            && screen_text(b).contains("1240 — server")
            && screen_text(b).contains("1250 — worker")
    })?;
    app.write("5\t")?;
    app.wait_until(|b| draft(b, "kill -9 1250"))?;
    assert_eq!(
        fs::read_to_string(app.home.join("calls"))?.lines().count(),
        7
    );
    app.write("\x03")?;
    app.exit()
}

#[test]
fn cd_tab_completes_the_starting_directory_after_repeated_cd_to_itself() -> io::Result<()> {
    let root = temp_home()?.canonicalize()?;
    let home = root.join("euclid");
    let cwd = home.join("Projects/theseus-shell");
    fs::create_dir_all(&cwd)?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    let command = "cd ~/Projects/theseus-shell/";
    for count in 1..=2 {
        app.write(&format!("{command}\r"))?;
        app.wait_until(|b| draft(b, "") && screen_text(b).matches(command).count() == count)?;
    }
    app.write("cd thes\t")?;
    let completed = app.wait_until(|b| draft(b, command))?;
    let trace = xterm::Trace::default();
    trace.checkpoint(completed.len(), "completed");
    app.write("\x03cd ~\r")?;
    app.wait_until(|b| screen_text(b).contains("tester euclid>"))?;
    app.write("cd thes\t")?;
    let from_home =
        app.wait_until(|b| screen_text(b).contains("tester euclid> cd ~/Projects/theseus-shell/"))?;
    trace.checkpoint(from_home.len(), "from-home");
    trace.export("completion-cd-current", &from_home)?;
    app.write("\r")?;
    app.wait_until(|b| draft(b, ""))?;
    app.write("cd ..\r")?;
    app.wait_until(|b| screen_text(b).contains("tester Projects>"))?;
    app.write("cd thes\t")?;
    app.wait_until(|b| screen_text(b).contains("tester Projects> cd theseus-shell/"))?;
    app.write("\x03")?;
    app.exit()?;
    fs::remove_dir(root)
}

#[test]
fn cd_tab_combines_local_and_ranked_visits_and_only_enter_changes_directory() -> io::Result<()> {
    let home = temp_home()?.canonicalize()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    for name in ["okko-air", "okko-web", "okko-deleted"] {
        fs::create_dir_all(home.join("Projects").join(name))?;
    }
    let mut app = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    for name in ["okko-web", "okko-deleted", "okko-web", "okko-air"] {
        let from = app.transcript_len();
        app.write(&format!("cd ~/Projects/{name}\r"))?;
        let prompt = format!("tester {name}>");
        app.wait_until(|b| {
            find_bytes(&b[from..], b"\x1b]7;").is_some() && screen_rows(b).contains(&prompt)
        })?;
    }
    app.write("cd ~/theseus-shell\r")?;
    app.wait_until(|b| draft(b, ""))?;
    fs::remove_dir(home.join("Projects/okko-deleted"))?;
    fs::create_dir(cwd.join("okko-local"))?;
    app.write("\x0ccd okko\t")?;
    let trace = xterm::Trace::default();
    let mixed = app.wait_until(|b| {
        let text = screen_text(b);
        draft(b, "cd okko")
            && text.contains("> okko-local/")
            && text.contains("  ~/Projects/okko-web/")
            && text.contains("  ~/Projects/okko-air/")
    })?;
    trace.checkpoint(mixed.len(), "mixed");
    app.write("-w\t")?;
    app.wait_until(|b| draft(b, "cd ~/Projects/okko-web/"))?;
    fs::remove_dir(cwd.join("okko-local"))?;
    app.write("\x1f\t")?;
    let menu = app.wait_until(|b| {
        let text = screen_text(b);
        draft(b, "cd okko")
            && text.contains("> ~/Projects/okko-web/")
            && text.contains("  ~/Projects/okko-air/")
            && !text.contains("okko-deleted")
    })?;
    trace.checkpoint(menu.len(), "menu");
    app.write("\x1b")?;
    app.wait_until(|b| draft(b, "cd okko") && !screen_text(b).contains("~/Projects/"))?;
    app.write("\t")?;
    app.wait_until(|b| screen_text(b).contains("> ~/Projects/okko-web/"))?;
    app.write("-a")?;
    let filtered = app.wait_until(|b| {
        draft(b, "cd okko-a")
            && screen_text(b).contains("> ~/Projects/okko-air/")
            && !screen_text(b).contains("okko-web")
    })?;
    trace.checkpoint(filtered.len(), "filtered");
    app.write("\t")?;
    let accepted = app.wait_until(|b| {
        draft(b, "cd ~/Projects/okko-air/") && !screen_text(b).contains("> ~/Projects/")
    })?;
    trace.checkpoint(accepted.len(), "accepted");
    app.write("\x1f")?;
    app.wait_until(|b| draft(b, "cd okko"))?;
    app.write("\t")?;
    app.wait_until(|b| screen_text(b).contains("> ~/Projects/okko-web/"))?;
    app.write("\r")?;
    app.wait_until(|b| draft(b, "cd ~/Projects/okko-web/"))?;
    let from = app.transcript_len();
    app.write("\r")?;
    let entered = app.wait_until(|b| {
        screen_text(b).contains("tester okko-web>")
            && find_bytes(&b[from..], b"/Projects/okko-web\x1b\\").is_some()
    })?;
    trace.checkpoint(entered.len(), "entered");
    trace.export("completion-cd-history", &entered)?;
    app.exit()
}

#[test]
fn cd_tab_remembers_a_final_function_visit_across_tabs_and_restarts() -> io::Result<()> {
    let home = temp_home()?.canonicalize()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    fs::create_dir_all(home.join("Projects/Мой проект"))?;
    let mut first = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    first.keep_home();
    let mut second = ApplicationPty::start_with_home_and_cwd(home.clone(), &cwd)?;
    second.keep_home();
    first.write("/shell jump() { cd ~/Projects/'Мой проект'; }; jump && false\r")?;
    first.wait_until(|b| screen_text(b).contains("tester Мой проект>"))?;
    second.write("cd Мо\t")?;
    second.wait_until(|b| draft(b, r"cd ~/Projects/Мой\ проект/"))?;
    second.write("\x03")?;
    second.exit()?;
    first.exit()?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    app.write("cd Мо\r")?;
    // Bash can quote non-ASCII bytes in diagnostics. Check the submitted
    // command and unchanged prompt without depending on the shell's locale.
    app.wait_until(|b| {
        draft(b, "")
            && screen_rows(b)
                .iter()
                .any(|row| row == "tester theseus-shell> cd Мо")
    })?;
    assert_eq!(history_entries(&app.home)?.last().unwrap()["text"], "cd Мо");
    app.write("cd Мо\t")?;
    app.wait_until(|b| draft(b, r"cd ~/Projects/Мой\ проект/"))?;
    app.write("\r")?;
    app.wait_until(|b| screen_text(b).contains("tester Мой проект>"))?;
    app.exit()
}

#[test]
fn history_browses_individual_runs_and_deletes_only_the_confirmed_row() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let trace = xterm::Trace::default();
    let db = rusqlite::Connection::open(app.home.join(".theseus/persist/persist.sqlite3")).unwrap();
    db.execute_batch("INSERT INTO history(command,kind,mode,source,shared,cwd,started_ms,duration_ms,exit_code,output,output_bytes)
        VALUES ('echo REMOTE','shell','single_line','user',1,'/other',1000,37,0,'REMOTE_ONLY',11),
               ('echo AUTO','shell','single_line','agent',1,'/other',2000,10,0,'TOOL_ONLY',9);").unwrap();
    for _ in 0..2 {
        app.write("printf 'RESULT_%s\\n' GOOD; false")?;
        app.wait_until(|b| draft(b, "printf 'RESULT_%s\\n' GOOD; false"))?;
        run_completed(&mut app, "RESULT_GOOD")?;
    }
    app.write("\x0c\x12")?;
    app.wait_until(|b| {
        let s = screen_text(b);
        s.matches("[shell] printf").count() == 1 && s.contains("echo REMOTE")
    })?;
    app.write("\x03/history\r")?;
    let menu = app.wait_until(|b| {
        let s = screen_text(b);
        s.matches("[shell] printf").count() == 2
            && s.contains("echo REMOTE")
            && !s.contains("echo AUTO")
            && s.contains("✗ 1")
            && s.contains("Ctrl+O")
    })?;
    trace.checkpoint(menu.len(), "menu");
    app.write("\x01")?;
    app.wait_until(|b| screen_text(b).contains("[bash] echo AUTO"))?;
    app.write("\x1b[B\x1b[B\r")?;
    app.wait_until(|b| screen_text(b).contains("TOOL_ONLY"))?;
    app.write("\x0f")?;
    app.wait_until(|b| screen_text(b).contains("> [bash] echo AUTO"))?;
    app.write("\x0c")?;
    app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("[shell] printf") && !s.contains("echo REMOTE") && !s.contains("echo AUTO")
    })?;
    app.write("\x06result_good")?;
    app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("Output: result_good") && s.matches("[shell] printf").count() == 2
    })?;
    app.write("\x1b[B\x0f")?;
    let preview = app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("Output #3") && s.contains("RESULT_GOOD") && !s.contains("Enter: insert")
    })?;
    trace.checkpoint(preview.len(), "preview");
    app.write("\x1b")?;
    app.wait_until(|b| screen_text(b).contains("Output: result_good"))?;
    app.write("\x1b[3~")?;
    app.wait_until(|b| screen_text(b).contains("Delete #3"))?;
    app.write("n")?;
    app.wait_until(|b| !screen_text(b).contains("Delete #3"))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM history", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4
    );
    app.write("\x1b[3~")?;
    app.wait_until(|b| screen_text(b).contains("Delete #3"))?;
    app.write("y")?;
    let deleted = app.wait_until(|b| {
        let s = screen_text(b);
        s.contains("> [shell] printf")
            && s.matches("[shell] printf").count() == 1
            && !s.contains("Delete #3")
    })?;
    trace.checkpoint(deleted.len(), "deleted");
    assert_eq!(
        db.query_row(
            "SELECT group_concat(id ORDER BY id) FROM history",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "1,2,4"
    );
    app.write("\r")?;
    let done = app.wait_until(|b| draft(b, "printf 'RESULT_%s\\n' GOOD; false"))?;
    trace.checkpoint(done.len(), "inserted");
    trace.export("history-output", &done)?;
    app.write("\x03")?;
    app.exit()
}
