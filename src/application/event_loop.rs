//! Managed scheduling: ready input, bounded backend work, then a coalesced frame.

use super::{
    Application, Interaction, TerminalAction,
    ansi::char_len,
    interaction::{interaction_needs_input, is_key_action},
    terminal,
};
use crate::terminal_renderer::managed::{ExternalPublication, ManagedRenderer, PromptMark};
use crate::terminal_renderer::{RenderLine, TerminalSize, VirtualCursor, VirtualScreen};
use crossterm::{
    SynchronizedUpdate,
    event::{Event, KeyCode, KeyModifiers},
    terminal::size,
};
use std::io::{self, Write};
use std::time::{Duration, Instant};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);

pub(super) fn run_interactive_application(
    app: &mut Application,
    exit_when_command_editor_returns: bool,
) -> io::Result<i32> {
    if !exit_when_command_editor_returns {
        if let Some(path) = &app.working_dir {
            app.history.visit(path);
        }
        app.refresh_skill_preview();
        app.refresh_prompt();
    }
    app.ensure_shell_session()?;
    if app.terminal.is_none() {
        app.terminal = Some(terminal::TerminalController::enter()?);
    }
    let mut stdout = io::BufWriter::new(app.terminal.as_ref().unwrap().writer());
    if let Some(path) = &app.working_dir {
        terminal::report_working_directory(&mut stdout, path)?;
    }
    let mut renderer = ManagedRenderer::default();
    let integration = !exit_when_command_editor_returns
        && std::env::var_os("TERM").is_none_or(|term| term != "dumb");
    if integration {
        app.sync_title(&mut stdout)?;
    }
    if integration
        && (std::env::var_os("TERM_PROGRAM").is_some_and(|term| term == "ghostty")
            || std::env::var_os("TERM").is_some_and(|term| term == "xterm-ghostty"))
    {
        renderer.enable_ghostty_redraw();
    }
    app.prompt_due = integration;
    let mut next_prompt = None;
    let mut last_frame = Instant::now() - FRAME_INTERVAL;
    let mut pending_input = None;
    let mut dirty = true;
    let mut last_size = None;
    let mut last_status = None;

    loop {
        // Drain a bounded input batch before potentially expensive Markdown work.
        // Stop on a pending shell command before decoding its stdin, then
        // commit the submission frame and transfer the raw byte lease below.
        for _ in 0..32 {
            if last_size.is_none() && integration {
                break;
            }
            let event = match pending_input.take() {
                Some(event) => Some(event),
                None => app.terminal.as_ref().unwrap().next_event(Duration::ZERO)?,
            };
            let Some(event) = event else {
                break;
            };
            // While the final layout catches up, keep accepting draft text.
            // A new submission or menu must not overtake the previous prompt.
            if next_prompt.is_some() && !is_draft_text(&event) {
                pending_input = Some(event);
                break;
            }
            let idle = app.active_operation.is_none();
            dirty |= handle_event(app, &mut renderer, event)?;
            if integration && idle && app.active_operation.as_ref().is_some_and(|op| op.ran_agent) {
                // No agent output has been polled yet, even for an immediate reply.
                render_submission(app, &mut renderer, &mut stdout, false)?;
                terminal::start_output(&mut stdout)?;
            }
            if app.exit_requested
                || app.pending_shell.is_some()
                || (integration
                    && app.prompt_due
                    && app.active_operation.is_none()
                    && !interaction_needs_input(&app.interaction))
            {
                break;
            }
        }
        if app.exit_requested {
            if app.switch.is_some() && app.active_operation.is_some() {
                // Drain cancellation and persist the final status before dropping this session.
                app.wait_for_operation()?;
            }
            // Complete any batched native publication before the document and
            // its writer are dropped. No producers can append after this point.
            let (width, height) = size()?;
            let size = TerminalSize::new(width, height);
            app.prepare_document(size.width)?;
            if let Some(layout) = app.prepared_layout.take() {
                renderer.install_layout(layout);
            }
            let screen = committed_screen(app, size);
            renderer.render_final(&mut stdout, &screen, &app.publication, size)?;
            return Ok(app.last_command_status);
        }
        if let Some(action) = app.pending_shell.take() {
            render_submission(app, &mut renderer, &mut stdout, true)?;
            let presentation = match action {
                TerminalAction::Command(command) => {
                    let previous_dir = app.working_dir.clone();
                    if integration && app.active_operation.is_none() {
                        terminal::start_output(&mut stdout)?;
                    }
                    let result = app.run_shell_now(&command);
                    if let Some(input) = app.pending_command_log.take() {
                        app.log_command_finish(&input, result.as_ref().err());
                    }
                    let presentation = result?.expect("managed command has a terminal lease");
                    if integration && app.active_operation.is_none() {
                        app.prompt_due = false;
                        next_prompt = Some(PromptMark::Completed(app.last_command_status));
                    }
                    if let Some(path) = &app.working_dir
                        && Some(path) != previous_dir.as_ref()
                    {
                        terminal::report_working_directory(&mut stdout, path)?;
                        app.refresh_skill_preview();
                    }
                    app.return_to_command_editor();
                    presentation
                }
                TerminalAction::EditDraft => app.edit_draft_now()?,
            };
            if integration {
                // Shell hooks and editors can replace the title even without a cd.
                app.sync_title(&mut stdout)?;
                app.sync_colors(&mut stdout, true)?;
            }
            let (width, height) = crossterm::terminal::size()?;
            let size = TerminalSize::new(width, height);
            app.prepare_document(size.width)?;
            // Adoption needs the previous managed frame's physical layout;
            // install this new layout only when the following UI frame renders.
            app.take_physical_invalidation();
            let publication = app.publication.clone();
            renderer.adopt_external_output(
                &mut stdout,
                app.screen(size),
                &publication,
                size,
                ExternalPublication {
                    scrolled: presentation.display.scrolled,
                    cleared: presentation.display.cleared,
                    source: presentation.published,
                },
            )?;
            dirty = true;
        }
        // A probe reply may be the only input since the last frame. Send
        // queries immediately, but keep palette changes with their repaint.
        let mut colors = Vec::new();
        let mut repaint = false;
        if integration {
            let update = app.sync_colors(&mut colors, false)?;
            renderer.foreground = update.foreground;
            dirty |= app.set_theme_limited(update.limited);
            repaint = update.repaint;
            if repaint {
                renderer.invalidate_viewport();
            } else if !colors.is_empty() {
                stdout.write_all(&colors)?;
                stdout.flush()?;
            }
        }
        dirty |= app
            .prompt
            .poll(app.working_dir.as_deref(), app.config.shell_settings.prompt);
        dirty |= app.poll_completion();
        if let Interaction::History(browser) = &mut app.interaction {
            dirty |= browser.poll(&app.workspace);
        }
        // Persist one draft per input batch, including changes made by Tab.
        if dirty {
            app.sync_multiline_draft();
        }
        let running = app.active_operation.as_ref().is_some_and(|op| op.ran_agent);
        dirty |= app.poll_operation()?;
        if integration && running && app.active_operation.is_none() {
            app.prompt_due = false;
            next_prompt = Some(PromptMark::Completed(app.last_command_status));
        } else if integration
            && app.prompt_due
            && app.active_operation.is_none()
            && !interaction_needs_input(&app.interaction)
        {
            app.prompt_due = false;
            next_prompt = Some(PromptMark::Fresh);
        }
        let (width, height) = size()?;
        let terminal_size = TerminalSize::new(width, height);
        let status = app.operation_status_line();
        let status_changed = status != last_status;
        dirty |= last_size != Some(terminal_size);
        if repaint
            || (next_prompt.is_some() && (dirty || pending_input.is_some()))
            || frame_due(
                last_frame.elapsed(),
                dirty,
                status_changed,
                renderer.publication_pending(),
                app.layout_pending(terminal_size.width),
            )
        {
            // Only changed content/animation, resize, or unfinished publication/layout
            // needs a frame. Input remains interruptible during the wait below.
            app.refresh_document(terminal_size.width)?;
            if let Some(layout) = app.prepared_layout.take() {
                renderer.install_layout(layout);
            }
            let publication = app.publication.clone();
            let footer_start = app.transcript.len();
            // The menu extends below the cursor. Reserve its rows even when
            // the prompt was already at the bottom of an idle terminal.
            let pin_footer = app.active_operation.is_some()
                || matches!(&app.interaction, Interaction::Editor(editor) if editor.completion.is_some());
            // A completed reply can still be waiting for its final Markdown
            // frame. Cancellation already has visible feedback. Never stall
            // the next input action on background reflow.
            let pending_layout = app.layout_pending(terminal_size.width);
            if let Some(mark) = next_prompt
                && (!pending_layout
                    || matches!(mark, PromptMark::Fresh)
                    || app.layout_feedback.is_some()
                    || pending_input.is_some())
            {
                renderer.mark_next_prompt(
                    mark,
                    app.committed_lines() + usize::from(app.layout_feedback.is_some()),
                );
                next_prompt = None;
            } else if next_prompt.is_none()
                && app.active_operation.is_none()
                && !interaction_needs_input(&app.interaction)
                && renderer.should_restore_prompt(terminal_size)
            {
                renderer.mark_next_prompt(
                    PromptMark::Redraw,
                    app.committed_lines() + usize::from(app.layout_feedback.is_some()),
                );
            }
            let screen = app.screen(terminal_size);
            let mut draw = |out: &mut _| {
                if pending_layout && renderer.needs_reflow(terminal_size.width) {
                    renderer.render_pending_resize(
                        out,
                        screen,
                        &publication,
                        footer_start,
                        terminal_size,
                    )
                } else {
                    renderer.render(
                        out,
                        screen,
                        &publication,
                        footer_start,
                        pin_footer,
                        terminal_size,
                    )
                }
            };
            if repaint {
                stdout.sync_update(|out| {
                    out.write_all(&colors)?;
                    draw(out)
                })??;
            } else {
                draw(&mut stdout)?;
            }
            last_frame = Instant::now();
            last_size = Some(terminal_size);
            last_status = status;
            dirty = false;
            if exit_when_command_editor_returns
                && app.active_operation.is_none()
                && !interaction_needs_input(&app.interaction)
                && !renderer.publication_pending()
                && !app.layout_pending(terminal_size.width)
            {
                return Ok(app.last_command_status);
            }
        }
        let wait = event_wait(
            last_frame.elapsed(),
            dirty || status_changed,
            app.active_operation.is_some()
                || app.completions.waiting()
                || app.prompt.pending()
                || matches!(&app.interaction, Interaction::History(browser) if browser.pending()),
            app.layout_pending(terminal_size.width),
            renderer.publication_pending(),
        );
        if pending_input.is_none() {
            pending_input = app.terminal.as_ref().unwrap().next_event(wait)?;
        }
    }
}

fn is_draft_text(event: &Event) -> bool {
    matches!(event, Event::Paste(text) if !text.ends_with(['\r', '\n']))
        || matches!(event, Event::Key(key) if matches!(key.code, KeyCode::Char(_))
            && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT))
}

// Kept separate so scheduling budgets can be checked without wall-clock timing.
fn frame_due(
    elapsed: Duration,
    dirty: bool,
    status_changed: bool,
    publication: bool,
    layout: bool,
) -> bool {
    elapsed >= FRAME_INTERVAL && (dirty || status_changed || publication || layout)
}

fn event_wait(
    elapsed: Duration,
    dirty: bool,
    active: bool,
    layout: bool,
    publication: bool,
) -> Duration {
    if dirty || publication {
        FRAME_INTERVAL.saturating_sub(elapsed)
    } else if active || layout {
        // Backend channels are polled once per frame budget. Do not use the
        // expired last-frame deadline when no frame was necessary.
        FRAME_INTERVAL
    } else {
        // Raw input wakes poll immediately. Geometry is sampled at this bound
        // because our raw byte decoder does not produce Resize events.
        Duration::from_millis(100)
    }
}

/// A PTY lease requires the entire document to be published. An agent
/// submission can use the pending input lines while Markdown reflows.
fn render_submission(
    app: &mut Application,
    renderer: &mut ManagedRenderer,
    output: &mut impl Write,
    lease: bool,
) -> io::Result<()> {
    let (width, height) = size()?;
    let size = TerminalSize::new(width, height);
    if lease {
        app.prepare_document(size.width)?;
    } else {
        app.refresh_document(size.width)?;
    }
    if let Some(layout) = app.prepared_layout.take() {
        renderer.install_layout(layout);
    }
    let screen = committed_screen(app, size);
    renderer.follow_output();
    loop {
        renderer.render(
            output,
            &screen,
            &app.publication,
            screen.lines.len(),
            false,
            size,
        )?;
        if !lease || !renderer.publication_pending() {
            return Ok(());
        }
    }
}

/// At exit or shell hand-off the submitted command already belongs to the
/// document. An editor/footer would be a second visible copy of that command.
fn committed_screen(app: &mut Application, size: TerminalSize) -> VirtualScreen {
    let length = app.committed_lines();
    let mut screen = app.screen(size).clone();
    screen.truncate(length);
    if screen.lines.is_empty() {
        screen.push_render_line(&RenderLine::plain(""));
    }
    let last = screen.lines.len() - 1;
    screen.cursor = VirtualCursor {
        line: last,
        char_offset: char_len(&screen.lines[last]),
    };
    screen.dirty_from = screen.dirty_from.min(last);
    screen
}

fn handle_event(
    app: &mut Application,
    renderer: &mut ManagedRenderer,
    event: Event,
) -> io::Result<bool> {
    if let Event::Key(key) = &event
        && matches!(app.interaction, Interaction::Editor(_))
        && is_key_action(key.kind)
    {
        let (_, height) = size()?;
        match key.code {
            KeyCode::PageUp => {
                renderer.scroll_back(usize::from(height).saturating_sub(2));
                return Ok(true);
            }
            KeyCode::PageDown => {
                renderer.scroll_forward(usize::from(height).saturating_sub(2));
                return Ok(true);
            }
            KeyCode::End => renderer.follow_output(),
            _ => {}
        }
    }
    let changed = app.handle_event(event)?;
    if changed && app.take_physical_invalidation() {
        let (width, _) = size()?;
        app.refresh_document(usize::from(width))?;
        renderer.clear_document();
    }
    Ok(changed)
}

#[cfg(test)]
mod performance_tests {
    use super::*;

    #[test]
    fn idle_has_no_frames_even_after_the_frame_deadline() {
        for milliseconds in 33..=1000 {
            assert!(!frame_due(
                Duration::from_millis(milliseconds),
                false,
                false,
                false,
                false
            ));
        }
    }

    #[test]
    fn waiting_for_provider_only_renders_changed_status() {
        let mut frames = 0;
        let mut last_frame = 0;
        let mut last_spinner = 0;
        for now in 1..=1000 {
            let spinner = now / 120;
            if frame_due(
                Duration::from_millis(now - last_frame),
                false,
                spinner != last_spinner,
                false,
                false,
            ) {
                frames += 1;
                last_frame = now;
                last_spinner = spinner;
            }
        }
        assert_eq!(
            frames, 8,
            "a waiting request needs only the eight animation updates"
        );
    }

    #[test]
    fn idle_wait_does_not_expire_with_the_last_frame() {
        assert!(
            event_wait(Duration::from_secs(1), false, false, false, false)
                >= Duration::from_millis(100)
        );
    }

    #[test]
    fn backend_wait_uses_a_frame_budget_without_five_ms_polling() {
        assert!(event_wait(Duration::ZERO, false, true, false, false) >= Duration::from_millis(30));
    }

    #[test]
    fn input_publication_and_layout_still_schedule_frames() {
        for (dirty, publication, layout) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            assert!(frame_due(FRAME_INTERVAL, dirty, false, publication, layout));
            assert!(!frame_due(
                Duration::ZERO,
                dirty,
                false,
                publication,
                layout
            ));
        }
    }
}
