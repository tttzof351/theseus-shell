use crate::application::picker::truncate_for_width;
use crate::logging::{self, Export};
use std::io::{self, IsTerminal, Write};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SessionCommand {
    List {
        limit: Option<usize>,
        with_trajectory: bool,
        json: bool,
    },
    ExportAll,
    Export(Export, String),
}

impl SessionCommand {
    pub(super) fn parse(flag: &str, args: &[String]) -> Result<Self, String> {
        let kind = match flag {
            "--list-sessions" => return Self::parse_list(args),
            "--export-logs" if args.is_empty() => return Ok(Self::ExportAll),
            "--export-logs" => Export::Logs,
            "--export-trajectory" => Export::Trajectory,
            "--export-session" => Export::Session,
            _ => unreachable!(),
        };
        let [selector] = args else {
            return Err(format!("{flag} requires one session ID or latest"));
        };
        if selector == "latest" {
            return Ok(Self::Export(kind, selector.clone()));
        }
        let prefix = selector.replace('-', "");
        if prefix.is_empty()
            || prefix.len() > 32
            || selector.ends_with('-')
            || !selector
                .bytes()
                .enumerate()
                .all(|(i, c)| c.is_ascii_hexdigit() || (c == b'-' && matches!(i, 8 | 13 | 18 | 23)))
        {
            return Err(format!("{flag} expects a UUID, unique prefix or latest"));
        }
        Ok(Self::Export(kind, prefix.to_ascii_lowercase()))
    }

    fn parse_list(args: &[String]) -> Result<Self, String> {
        let mut json = false;
        let mut with_trajectory = false;
        let mut limit = None;
        let mut args = args.iter();
        while let Some(option) = args.next() {
            match option.as_str() {
                "--json" if !json => json = true,
                "--with-trajectory" if !with_trajectory => with_trajectory = true,
                "--limit" if limit.is_none() => {
                    let n = args
                        .next()
                        .and_then(|s| s.parse().ok())
                        .ok_or("--limit requires a non-negative integer")?;
                    limit = Some(n);
                }
                _ => {
                    return Err(format!(
                        "unexpected or repeated --list-sessions option: {option}"
                    ));
                }
            }
        }
        Ok(Self::List {
            limit,
            with_trajectory,
            json,
        })
    }

    pub(super) fn run(self, dir: &std::path::Path, mut out: impl Write) -> io::Result<()> {
        let (limit, with_trajectory, json) = match self {
            Self::ExportAll => return logging::export(dir, out, Export::Session, None),
            Self::Export(kind, id) => return logging::export(dir, out, kind, Some(&id)),
            Self::List {
                limit,
                with_trajectory,
                json,
            } => (limit, with_trajectory, json),
        };
        let sessions = logging::summaries(dir, limit, with_trajectory)?;
        if json {
            serde_json::to_writer(&mut out, &sessions)?;
            return writeln!(out);
        }
        let width = if sessions.iter().any(|s| !s.unique_prefix) {
            36
        } else {
            8
        };
        let preview_width = if io::stdout().is_terminal() {
            crossterm::terminal::size()
                .map(|(cols, _)| usize::from(cols).saturating_sub(width + 40).clamp(3, 96))
                .unwrap_or(96)
        } else {
            96
        };
        writeln!(
            out,
            "{:<width$}  {:19}  {:>8}  {:>5}  FIRST QUESTION",
            "ID", "STARTED (UTC)", "MESSAGES", "LOGS"
        )?;
        for session in sessions {
            let id = if session.unique_prefix {
                session.id.get(..8).unwrap_or(&session.id)
            } else {
                &session.id
            };
            let date = session
                .started
                .get(..19)
                .unwrap_or(&session.started)
                .replace('T', " ");
            let preview = session
                .first_question
                .as_deref()
                .unwrap_or_default()
                .replace(char::is_control, " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let question = if preview.is_empty() { "—" } else { &preview };
            writeln!(
                out,
                "{id:<width$}  {date:19}  {:>8}  {:>5}  {}",
                session.messages,
                session.logs,
                truncate_for_width(question, preview_width)
            )?;
        }
        Ok(())
    }
}
