//! Parse just enough of an unfinished line to locate a word and its quoting.
//! No expansion, evaluation or execution of the user's input.
use super::EditorMode;
use std::path::Path;

#[derive(Debug, Clone)]
pub(super) struct Token {
    pub words: Vec<String>,
    pub prefix: String,
    pub start: usize,
    pub end: usize,
    pub paths_only: bool,
    pub slash_commands: bool,
    pub variable: bool,
    bare_name: bool,
    close_brace: bool,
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
        let mut dollar = None;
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
                dollar = None;
            } else if !ask && quote.is_none() && c == '#' && i == start {
                return None;
            } else {
                if c == '$' && quote != Some('\'') && !ask {
                    dollar = if i > 0 && dollar == Some(i - 1) {
                        None
                    } else {
                        Some(i)
                    };
                }
                word.push(c);
            }
            i += 1;
        }

        // Replace just the identifier. Keep the dollar, surrounding quotes,
        // assignment and suffix intact, including when editing mid-word.
        if let Some(dollar) = dollar {
            let braced = chars.get(dollar + 1) == Some(&'{') && dollar + 1 < cursor;
            let start = dollar + 1 + usize::from(braced);
            let identifier = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
            if chars[start..cursor].iter().all(identifier)
                && !chars.get(start).is_some_and(char::is_ascii_digit)
            {
                let end = cursor + chars[cursor..].iter().take_while(|c| identifier(c)).count();
                return Some(Self {
                    words,
                    prefix: chars[start..cursor].iter().collect(),
                    start,
                    end,
                    variable: true,
                    bare_name: false,
                    close_brace: braced
                        && !matches!(
                            chars.get(end),
                            Some('}' | ':' | '-' | '+' | '?' | '=' | '%' | '#' | '[' | '/')
                        ),
                    paths_only: false,
                    slash_commands: false,
                    quote: None,
                    closed: false,
                });
            }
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
            variable: false,
            bare_name: !chars[start..i].contains(&'/'),
            close_brace: false,
            quote: opening,
            closed: quote.is_none(),
        })
    }

    pub fn directory_query(&self) -> bool {
        self.bare_name
            && !self.prefix.is_empty()
            && !self.prefix.starts_with(['-', '~', '$'])
            && !matches!(self.prefix.as_str(), "." | "..")
    }

    pub fn directory_value(&self, path: &str, home: Option<&Path>) -> String {
        // Tilde only expands outside quotes. Absolute paths work in either form.
        if self.quote.is_none()
            && let Some(home) = home
            && let Ok(relative) = Path::new(path).strip_prefix(home)
            && !relative.as_os_str().is_empty()
        {
            return format!("~/{}/", relative.display());
        }
        format!("{path}/")
    }

    pub fn render_directory(&self, value: &str) -> String {
        if let Some(relative) = value.strip_prefix("~/") {
            format!("~/{}", self.render_prefix(relative))
        } else {
            self.render(value)
        }
    }

    pub fn render(&self, value: &str) -> String {
        let mut out = self.render_prefix(value);
        if self.close_brace {
            out.push('}');
        }
        out
    }

    pub fn render_prefix(&self, value: &str) -> String {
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

    #[test]
    fn visited_paths_preserve_quoting_and_explicit_path_suffixes() {
        let home = Some(Path::new("/home/u"));
        let path = "/home/u/Проект $test";
        for (line, expected) in [
            ("cd Про", r"~/Проект\ \$test/"),
            ("cd 'Про'", "'/home/u/Проект $test/'"),
            ("cd \"Про\"", r#""/home/u/Проект \$test/""#),
        ] {
            let token = parse(line);
            assert_eq!(
                token.render_directory(&token.directory_value(path, home)),
                expected
            );
        }
        let token = Token::parse("cd dir/file", 6, EditorMode::Command, true).unwrap();
        assert!(!token.directory_query());
    }

    #[test]
    fn variables_respect_quotes_and_preserve_the_rest_of_the_word() {
        for line in [
            r"echo \$PATH",
            "echo '$PATH",
            "echo $1",
            "echo $$",
            "/ask $PATH",
            "echo $HOME/file",
        ] {
            assert!(!parse(line).variable, "{line}");
        }
        let token = Token::parse("echo \"${HOME}/dir\"", 10, EditorMode::Command, true).unwrap();
        assert!(token.variable);
        assert_eq!((token.start, token.end), (8, 12));
        assert_eq!(token.prefix, "HO");
        assert_eq!(token.render("HOME"), "HOME");
        let open = parse("DIR=${HO");
        assert_eq!(open.render_prefix("HOME"), "HOME");
        assert_eq!(open.render("HOME"), "HOME}");
    }
}
