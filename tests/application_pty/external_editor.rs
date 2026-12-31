use super::*;

const EDIT: &str = "\x18\x05";

fn prompt(bytes: &[u8], before: &str, after: &str) -> bool {
    use unicode_width::UnicodeWidthStr;
    let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
    parser.process(bytes);
    let screen = parser.screen();
    let (row, col) = screen.cursor_position();
    let left = format!("tester theseus-shell> {before}");
    !screen.alternate_screen()
        && usize::from(col) == left.width()
        && screen
            .rows(0, SIZE.cols)
            .nth(row.into())
            .is_some_and(|s| s.trim_end() == format!("{left}{after}").trim_end())
}

fn set_editor(app: &mut ApplicationPty, editor: &str) -> io::Result<()> {
    app.write(&format!(
        "export EDITOR=\"{editor}\"; printf 'EDITOR_%s\\n' READY\r"
    ))?;
    app.wait_until(|b| prompt(b, "", "") && screen_rows(b).iter().any(|s| s == "EDITOR_READY"))?;
    Ok(())
}

#[test]
fn vim_returns_a_draft_without_running_it_and_undo_restores_cursor() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let trace = xterm::Trace::default();
    set_editor(
        &mut app,
        "vim -u NONE -U NONE -i NONE -n -N --cmd 'set t_RV= t_u7='",
    )?;
    let history = history_entries(&app.home)?;
    app.write("\x0cecho ORIGINAL\x1b[D")?;
    app.wait_until(|b| prompt(b, "echo ORIGINA", "L"))?;
    app.write(EDIT)?;
    let opened = app.wait_until(|b| {
        let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
        parser.process(b);
        parser.screen().alternate_screen() && parser.screen().contents().contains("echo ORIGINAL")
    })?;
    trace.checkpoint(opened.len(), "opened");
    app.write("ccprintf 'EDITED_%s\\n' TEXT\x1b:wq\r")?;
    let edited = app.wait_until(|b| prompt(b, "printf 'EDITED_%s\\n' TEXT", ""))?;
    trace.checkpoint(edited.len(), "edited");
    assert_eq!(history_entries(&app.home)?, history);
    assert!(!screen_text(&edited).contains("EDITED_TEXT"));
    app.write("\x1f")?;
    let undo = app.wait_until(|b| prompt(b, "echo ORIGINA", "L"))?;
    trace.checkpoint(undo.len(), "undo");
    app.write("\x05_OK\r")?;
    let done =
        app.wait_until(|b| prompt(b, "", "") && screen_rows(b).iter().any(|s| s == "ORIGINAL_OK"))?;
    trace.checkpoint(done.len(), "done");
    trace.export("external-editor", &done)?;
    app.exit()
}

fn fixture(script: &str) -> io::Result<ApplicationPty> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    fs::write(
        cwd.join("test editor.sh"),
        format!(
            r#"set -eu
test -t 0 && test -t 1 || exit 88
printf '%s' "$1" > "$HOME/edited-path"
cp "$1" "$HOME/input"
{script}
"#
        ),
    )?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    set_editor(&mut app, "sh './test editor.sh'")?;
    Ok(app)
}

fn assert_cleaned(app: &ApplicationPty) -> io::Result<()> {
    let path = PathBuf::from(fs::read_to_string(app.home.join("edited-path"))?);
    assert!(
        !path.parent().unwrap().exists(),
        "temporary directory was left behind"
    );
    Ok(())
}

#[test]
fn nonzero_exit_preserves_draft_cursor_and_history() -> io::Result<()> {
    let mut app = fixture(r#"printf 'discarded\n' > "$1"; exit 17"#)?;
    let before = history_entries(&app.home)?;
    app.write(&format!("echo неизменно\x1b[D{EDIT}"))?;
    app.wait_until(|b| {
        prompt(b, "echo неизменн", "о") && screen_text(b).contains("exited with status 17")
    })?;
    assert_eq!(
        fs::read_to_string(app.home.join("input"))?,
        "echo неизменно\n"
    );
    assert_cleaned(&app)?;
    assert_eq!(history_entries(&app.home)?, before);
    app.write("\x05_OK\r")?;
    app.wait_until(|b| prompt(b, "", "") && screen_rows(b).iter().any(|s| s == "неизменно_OK"))?;
    app.exit()
}

#[test]
fn multiline_edits_return_to_the_original_mode_and_replace_the_draft() -> io::Result<()> {
    let mut app = fixture(r#"printf 'echo раз\r\n\r\necho два\r\n' > "$1""#)?;
    for mode in ["/ask", "/shell"] {
        app.write(&format!("{mode}\rone\rtwo{EDIT}"))?;
        app.wait_until(|b| screen_text(b).contains("· echo раз\n·\n· echo два"))?;
        assert_eq!(fs::read_to_string(app.home.join("input"))?, "one\ntwo\n");
        assert_cleaned(&app)?;
        let entries = history_entries(&app.home)?;
        let draft = entries.last().unwrap();
        assert_eq!(draft["text"], "echo раз\n\necho два");
        if mode == "/ask" {
            assert_eq!(draft["mode"], "multi_line_ask");
            app.write("\x1f")?;
            app.wait_until(|b| screen_text(b).contains("· one\n· two"))?;
            app.write("\x03")?;
            app.wait_until(|b| prompt(b, "", ""))?;
        } else {
            assert_eq!(draft["mode"], "multi_line_shell");
            app.write("\r/end\r")?;
            app.wait_until(|b| prompt(b, "", "") && screen_text(b).contains("раз\nдва"))?;
        }
    }
    app.exit()
}

#[test]
fn unchanged_file_preserves_cursor_and_undo_and_unrelated_keys_cancel_prefix() -> io::Result<()> {
    let mut app = fixture(r#"exit 0"#)?;
    app.write("echo A\x18B\x05\x1b[D")?;
    app.wait_until(|b| prompt(b, "echo A", "B"))?;
    assert!(!app.home.join("edited-path").exists());
    let start = app.transcript_len();
    app.write(EDIT)?;
    app.wait_until(|b| {
        find_bytes(&b[start..], b"\x1b[?2004h").is_some() && prompt(b, "echo A", "B")
    })?;
    assert_cleaned(&app)?;
    app.write("\x1f")?;
    app.wait_until(|b| prompt(b, "echo A", ""))?;
    app.write("\x03")?;
    app.exit()
}

#[test]
fn visual_fallback_handles_empty_input_and_does_not_evaluate_editor_arguments() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    fs::write(cwd.join("editor.sh"), r#"printf '%s\n' "$1" > "$2""#)?;
    let mut app = ApplicationPty::start_with_home_and_cwd(home, &cwd)?;
    app.write(r#"unset EDITOR; export VISUAL='sh ./editor.sh "$(touch BAD)"'; echo READY"#)?;
    app.write("\r")?;
    app.wait_until(|b| prompt(b, "", "") && screen_rows(b).iter().any(|s| s == "READY"))?;
    app.write(EDIT)?;
    app.wait_until(|b| prompt(b, "$(touch BAD)", ""))?;
    assert!(!cwd.join("BAD").exists());
    app.write("\x1f")?;
    app.wait_until(|b| prompt(b, "", ""))?;
    app.exit()
}

#[test]
fn invalid_edited_text_does_not_replace_the_input() -> io::Result<()> {
    let mut app = fixture(r#"printf '\033[2J' > "$1""#)?;
    app.write(&format!("echo initial{EDIT}"))?;
    app.wait_until(|b| {
        prompt(b, "echo initial", "") && screen_text(b).contains("unsupported control character")
    })?;
    assert_cleaned(&app)?;
    app.write("\x03")?;
    app.exit()
}
