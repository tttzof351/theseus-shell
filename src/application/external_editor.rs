//! Temporarily give the current shell PTY to the user's editor. Only the file
//! is imported, so the editor invocation never becomes a command or agent context.
use super::{Application, Interaction, ShellPresentation, terminal::ShellLease};
use crate::common::tmp_files::JobDirectory;
use std::{
    fs, io,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
};

impl Application {
    pub(super) fn edit_draft_now(&mut self) -> io::Result<ShellPresentation> {
        let mut lease = self
            .terminal
            .as_ref()
            .expect("interactive editor")
            .lease_shell()?;
        let result = self.edit_file(&mut lease);
        let display = lease.display();
        drop(lease);
        if let Err(error) = result {
            self.append_text(&format!("External editor: {error}. Draft unchanged.\n"));
        }
        Ok(ShellPresentation {
            display,
            published: None,
        })
    }

    fn edit_file(&mut self, lease: &mut ShellLease) -> io::Result<()> {
        let Interaction::Editor(editor) = &mut self.interaction else {
            return Ok(());
        };
        let original = editor.buffer.text();
        let job = JobDirectory::new()?;
        let path = job.0.join("draft.txt");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        // Treat one final newline as the editor's file terminator. An empty
        // last line in the draft therefore survives a round trip.
        if !original.is_empty() {
            writeln!(file, "{original}")?;
        }
        drop(file);
        let mut session = self
            .shell_session
            .as_ref()
            .expect("interactive shell")
            .lock()?;
        let command = session.editor_command(&path)?;
        let output =
            session.run_command_with_terminal(&command, lease.input.clone(), &mut lease.writer)?;
        drop(session);
        match output.status_code {
            Some(0) => {}
            Some(127) => return Err(io::Error::other("editor not found (check $EDITOR)")),
            Some(code) => return Err(io::Error::other(format!("exited with status {code}"))),
            None => return Err(io::Error::other("editor interrupted")),
        }
        // Editors can replace the file on save. Reopen it without following
        // symlinks or blocking the terminal on a FIFO.
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a regular draft file"));
        }
        let mut contents = String::new();
        file.read_to_string(&mut contents)?;
        let text = draft_text(&contents)?;
        if text != original {
            editor.stop_history();
            editor.prepare_edit();
            editor.checkpoint();
            editor.buffer.replace_with(&text);
        }
        Ok(())
    }
}

fn draft_text(contents: &str) -> io::Result<String> {
    let mut text = contents.replace("\r\n", "\n");
    if text.ends_with('\n') {
        text.pop();
    }
    if text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
        return Err(io::Error::other("unsupported control character in draft"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_only_the_editor_line_ending_and_reject_terminal_controls() {
        for (file, expected) in [
            ("", ""),
            ("\n", ""),
            ("no newline", "no newline"),
            ("  Привет\t猫 \r\n\r\n", "  Привет\t猫 \n"),
            ("a\n\nb\n", "a\n\nb"),
        ] {
            assert_eq!(draft_text(file).unwrap(), expected);
        }
        for file in ["bad\0data", "\x1b[2J", "a\rb", "a\x7fb"] {
            assert!(draft_text(file).is_err());
        }
    }
}
