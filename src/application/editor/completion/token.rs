//! Parse just enough of an unfinished line to locate a word and its quoting.
//! No expansion, evaluation or execution of the user's input.
use super::EditorMode;

#[derive(Debug, Clone)]
pub(super) struct Token {
    pub words: Vec<String>,
    pub prefix: String,
    pub start: usize,
    pub end: usize,
    pub paths_only: bool,
    pub slash_commands: bool,
    quote: Option<char>,
    closed: bool,
}

impl Token {
    pub fn parse(line: &str, cursor: usize, mode: EditorMode, first_line: bool) -> Option<Self> {
        let chars: Vec<_> = line.chars().collect();
        let inline = first_line && mode == EditorMode::Command;
        let ask = mode == EditorMode::Ask
            || (inline
                && line
                    .chars()
                    .take(cursor)
                    .collect::<String>()
                    .trim_start()
                    .strip_prefix("/ask")
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace)));
        let mut words = Vec::new();
        let mut word = String::new();
        let mut start = 0;
        let mut quote = None;
        let mut redirection = false;
        let mut i = 0;
        while i < cursor {
            let c = chars[i];
            if c == '\\' && quote != Some('\'') {
                if i + 1 < cursor {
                    let next = chars[i + 1];
                    if quote == Some('"') && !matches!(next, '"' | '\\' | '$' | '`') {
                        word.push(c);
                    }
                    word.push(next);
                    i += 1;
                }
            } else if quote == Some(c) {
                quote = None;
            } else if quote.is_none() && matches!(c, '\'' | '"') {
                quote = Some(c);
            } else if quote.is_none() && (c.is_whitespace() || "|;&<>".contains(c)) {
                if i > start {
                    if redirection {
                        redirection = false;
                    } else if !words.is_empty() || !assignment(&word) {
                        words.push(std::mem::take(&mut word));
                    }
                    word.clear();
                }
                if "|;&".contains(c) {
                    words.clear();
                    redirection = false;
                } else if "<>".contains(c) {
                    redirection = true;
                }
                start = i + 1;
            } else if !ask && quote.is_none() && c == '#' && i == start {
                return None;
            } else {
                word.push(c);
            }
            i += 1;
        }

        // Replace the whole active word, including a matching closing quote.
        // This avoids turning che|ckout into checkoutcheckout.
        let opening = chars
            .get(start)
            .copied()
            .filter(|c| matches!(c, '\'' | '"'));
        while let Some(&c) = chars.get(i) {
            if quote.is_none() && (c.is_whitespace() || "|;&<>".contains(c)) {
                break;
            }
            if c == '\\' && quote != Some('\'') && i + 1 < chars.len() {
                i += 1;
            } else if quote == Some(c) {
                quote = None;
            } else if quote.is_none() && matches!(c, '\'' | '"') {
                quote = Some(c);
            }
            i += 1;
        }

        let slash_commands = first_line
            && mode == EditorMode::Command
            && words.is_empty()
            && line.chars().take(start).all(char::is_whitespace);
        let paths_only = redirection || ask;
        if inline && words.first().is_some_and(|s| s == "/shell") {
            words.remove(0);
        }
        Some(Self {
            words,
            prefix: word,
            start,
            end: i,
            paths_only,
            slash_commands,
            quote: opening,
            closed: quote.is_none(),
        })
    }

    pub fn render(&self, value: &str) -> String {
        let mut out = String::new();
        if let Some(c) = self.quote {
            out.push(c);
        }
        for (i, c) in value.chars().enumerate() {
            match self.quote {
                Some('\'') if c == '\'' => {
                    out.push_str("'\\''");
                    continue;
                }
                Some('"') if matches!(c, '"' | '\\' | '$' | '`' | '!') => out.push('\\'),
                None if c.is_whitespace()
                    || "\\'\"$`&;|<>()*?[]{}!#".contains(c)
                    || (i == 0 && c == '~' && !self.prefix.starts_with("~/")) =>
                {
                    out.push('\\')
                }
                _ => {}
            }
            out.push(c);
        }
        if let Some(c) = self.quote
            && self.closed
        {
            out.push(c);
        }
        out
    }

    pub fn expand_home(&self) -> bool {
        self.quote.is_none() && self.prefix.starts_with("~/")
    }
}

fn assignment(s: &str) -> bool {
    s.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(s: &str) -> Token {
        Token::parse(s, s.chars().count(), EditorMode::Command, true).unwrap()
    }

    #[test]
    fn shell_segments_and_escaped_separators() {
        for sep in ["|", "||", "&&", ";"] {
            let token = parse(&format!("echo 'a | b' {sep} A=b git che"));
            assert_eq!(token.words, ["git"]);
            assert_eq!(token.prefix, "che");
        }
        assert_eq!(parse(r"echo a\ b\;c").prefix, "a b;c");
        assert!(parse("git checkout > fe").paths_only);
        assert_eq!(parse("/shell git sw").words, ["git"]);
        assert!(parse("/ask git sw").paths_only);
    }

    #[test]
    fn quoting_and_character_offsets() {
        let token =
            Token::parse("猫 | git 'checkout' later", 11, EditorMode::Command, true).unwrap();
        assert_eq!((token.start, token.end), (8, 18));
        assert_eq!(token.render("a'b"), "'a'\\''b'");
        assert_eq!(parse("cat \"some f").render("some file$"), "\"some file\\$");
        assert_eq!(parse("cat a").render("a `x`;"), r"a\ \`x\`\;");
    }
}
