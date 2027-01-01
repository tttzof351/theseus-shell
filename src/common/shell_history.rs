//! The editor and agent share execution IDs. Only completed shell commands
//! explicitly marked shared are visible through the read-only history tool.
use super::persist::budget;
use super::text::{TruncatePosition, truncate_utf8_to_bytes};
use rusqlite::{Connection, OpenFlags, Transaction, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const MAX_COMMAND: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HistorySettings {
    pub max_entries: usize,
    pub max_shared_entries: usize,
    pub max_output_size_kb: usize,
    pub max_total_output_size_mb: usize,
}

impl Default for HistorySettings {
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            max_shared_entries: 1_000,
            max_output_size_kb: 64,
            max_total_output_size_mb: 50,
        }
    }
}

impl HistorySettings {
    pub(crate) fn output_limit(self) -> usize {
        if self.max_shared_entries == 0 {
            return 0;
        }
        self.max_output_size_kb
            .saturating_mul(1024)
            .min(self.max_total_output_size_mb.saturating_mul(1024 * 1024))
    }

    // Apply a lowered per-command limit on open/reload, one row at a time.
    pub(crate) fn resize_outputs(self, tx: &Transaction<'_>) -> rusqlite::Result<()> {
        let limit = self.output_limit();
        if limit == 0 {
            tx.execute(
                "UPDATE history SET output=NULL,output_bytes=NULL
                WHERE shared=1 AND output IS NOT NULL",
                [],
            )?;
            return Ok(());
        }
        let ids = tx
            .prepare(
                "SELECT id FROM history WHERE shared=1 AND output IS NOT NULL
            AND octet_length(output)>?1",
            )?
            .query_map([budget(limit, 1)], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            let output = tx.query_row(
                "SELECT output,output_bytes FROM history WHERE id=?1",
                [id],
                |row| {
                    Ok(Output {
                        text: row.get(0)?,
                        bytes: row.get(1)?,
                    })
                },
            )?;
            tx.execute(
                "UPDATE history SET output=?1 WHERE id=?2",
                params![output.stored(limit), id],
            )?;
        }
        Ok(())
    }
}

// Retire both sources together while preserving the editor's longer recall.
pub fn prune(tx: &Transaction<'_>, limits: HistorySettings) -> rusqlite::Result<()> {
    let cutoff: Option<i64> = tx.query_row(
        "SELECT (SELECT id FROM history WHERE shared=1 ORDER BY id DESC LIMIT 1 OFFSET ?1)",
        [budget(limits.max_shared_entries, 1)],
        |r| r.get(0),
    )?;
    if let Some(id) = cutoff {
        tx.execute(
            "DELETE FROM history WHERE shared=1 AND id<=?1 AND source='agent'",
            [id],
        )?;
        tx.execute(
            "UPDATE history SET shared=0, output=NULL, output_bytes=NULL
                    WHERE shared=1 AND id<=?1 AND source='user'",
            [id],
        )?;
    }
    // output_bytes describes the original stream. Charge the actual UTF-8
    // payload, including truncation markers, against the disk budget.
    let total: i64 = tx.query_row(
        "SELECT COALESCE(SUM(octet_length(output)),0)
        FROM history WHERE shared=1 AND output IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let limit = budget(limits.max_total_output_size_mb, 1024 * 1024);
    if total > limit {
        tx.execute(
            "UPDATE history SET output=NULL,output_bytes=NULL WHERE id IN (
            SELECT id FROM (
                SELECT id,SUM(octet_length(output)) OVER (ORDER BY id DESC) AS size
                FROM history WHERE shared=1 AND output IS NOT NULL
            ) WHERE size>?1)",
            [limit],
        )?;
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) struct History {
    database: PathBuf,
    pub cwd: String,
    session: String,
    save_output: bool,
    limits: HistorySettings,
}

impl History {
    pub fn new(
        database: &Path,
        cwd: &Path,
        session: String,
        save_output: bool,
        limits: HistorySettings,
    ) -> Option<Self> {
        Some(Self {
            database: database.to_owned(),
            cwd: cwd.canonicalize().ok()?.to_str()?.to_owned(),
            session,
            save_output,
            limits,
        })
    }

    pub fn reader(&self) -> rusqlite::Result<Option<Connection>> {
        if !self.database.exists() {
            return Ok(None);
        }
        let db = Connection::open_with_flags(&self.database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_millis(100))?;
        Ok(Some(db))
    }

    pub fn start_bash(&self) -> Execution<'_> {
        Execution {
            history: self,
            started: Instant::now(),
            started_ms: (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
        }
    }

    pub fn capture(&self) -> Option<Capture> {
        let limit = self.limits.output_limit();
        (self.save_output && limit > 0).then(|| Capture::new(limit))
    }
}

pub(crate) struct Execution<'a> {
    history: &'a History,
    started: Instant,
    started_ms: i64,
}

impl Execution<'_> {
    pub fn finish(
        self,
        command: &str,
        status: Option<i32>,
        output: Option<&Output>,
    ) -> rusqlite::Result<()> {
        let duration_ms = self.started.elapsed().as_millis() as i64;
        let h = self.history;
        let mut db = Connection::open_with_flags(&h.database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let limit = h.limits.output_limit();
        let output = output.filter(|_| h.save_output && limit > 0);
        tx.execute(
            "INSERT INTO history
            (cwd,session_id,source,kind,mode,shared,started_ms,duration_ms,exit_code,command,output,output_bytes)
            VALUES (?1,?2,'agent','shell','single_line',1,?3,?4,?5,?6,?7,?8)",
            params![h.cwd, h.session, self.started_ms, duration_ms, status,
                truncate_utf8_to_bytes(command, MAX_COMMAND, TruncatePosition::Middle),
                output.map(|o| o.stored(limit)), output.map(|o| o.bytes)],
        )?;
        prune(&tx, h.limits)?;
        tx.commit()
    }
}

pub(crate) struct Output {
    pub text: String,
    pub bytes: usize,
}

impl Output {
    pub fn stored(&self, limit: usize) -> std::borrow::Cow<'_, str> {
        if self.text.len() <= limit {
            return std::borrow::Cow::Borrowed(&self.text);
        }
        // Leave room for the marker so the entire saved value fits the cap.
        let marker = "\n[truncated]\n";
        let payload = limit.saturating_sub(marker.len());
        let end = self.text.floor_char_boundary(payload / 2);
        let start = self
            .text
            .ceil_char_boundary(self.text.len() - (payload - payload / 2));
        format!("{}{marker}{}", &self.text[..end], &self.text[start..]).into()
    }

    pub fn preview(self, limit: usize) -> String {
        if self.text.len() <= limit {
            return self.text;
        }
        let end = self.text.floor_char_boundary(limit / 2);
        let start = self
            .text
            .ceil_char_boundary(self.text.len() - (limit - limit / 2));
        let removed = self.bytes - end - (self.text.len() - start);
        format!(
            "{}\n[truncated {removed} bytes]\n{}",
            &self.text[..end],
            &self.text[start..]
        )
    }
}

// Parse before slicing. Escape sequences, UTF-8 and alternate screens can
// span arbitrary PTY chunks, including the entire omitted middle.
pub(crate) struct Capture {
    parser: vte::Parser,
    text: PlainText,
}

#[derive(Default)]
struct PlainText {
    limit: usize,
    alternate: bool,
    head: String,
    tail: VecDeque<u8>,
    bytes: usize,
}

impl Default for Capture {
    fn default() -> Self {
        Self::new(HistorySettings::default().output_limit())
    }
}

impl Capture {
    pub fn new(limit: usize) -> Self {
        Self {
            parser: vte::Parser::new(),
            text: PlainText {
                limit,
                ..Default::default()
            },
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.text, bytes);
    }

    pub fn finish(self) -> Output {
        let PlainText {
            mut head,
            mut tail,
            bytes,
            ..
        } = self.text;
        while tail.front().is_some_and(|b| b & 0xc0 == 0x80) {
            tail.pop_front();
        }
        let omitted = bytes - head.len() - tail.len();
        if omitted > 0 {
            head.push_str(&format!("\n[truncated {omitted} bytes]\n"));
        }
        head.push_str(std::str::from_utf8(tail.make_contiguous()).expect("complete UTF-8 suffix"));
        Output { text: head, bytes }
    }
}

impl PlainText {
    fn append(&mut self, c: char) {
        if self.alternate || self.limit == 0 {
            return;
        }
        self.bytes += c.len_utf8();
        if self.bytes <= self.limit / 2 {
            self.head.push(c);
        } else {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                if self.tail.len() == self.limit - self.head.len() {
                    self.tail.pop_front();
                }
                self.tail.push_back(b);
            }
        }
    }
}

impl vte::Perform for PlainText {
    fn print(&mut self, c: char) {
        if !c.is_control() {
            self.append(c);
        }
    }
    fn execute(&mut self, byte: u8) {
        if matches!(byte, b'\n' | b'\t') {
            self.append(byte as char);
        }
    }
    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if !ignore
            && intermediates == b"?"
            && matches!(action, 'h' | 'l')
            && params.iter().any(|p| matches!(p, [47] | [1047] | [1049]))
        {
            self.alternate = action == 'h';
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_filters_split_terminal_sequences_and_keeps_both_ends() {
        let max_output = HistorySettings::default().output_limit();
        let mut capture = Capture::default();
        let text = format!(
            "\x1b[32mначало\x1b[0m\r\n\x1b]0;title\x07\x1b[?1049hsecret\x1b[?1049l{}end",
            "猫".repeat(max_output)
        );
        for chunk in text.as_bytes().chunks(2) {
            capture.push(chunk);
        }
        let saved = capture.finish();
        assert!(saved.text.starts_with("начало\n猫"));
        assert!(saved.text.ends_with("猫end"));
        assert!(saved.text.contains("[truncated "));
        assert_eq!(saved.bytes, "начало\nend".len() + max_output * 3);
        assert!(saved.text.len() <= max_output + 40);
        assert!(!saved.text.contains('�'));
        let omitted = saved.bytes - "начало".len() - 12;
        assert_eq!(
            saved.preview(24),
            format!("начало\n[truncated {omitted} bytes]\n猫猫猫end")
        );
    }
}
