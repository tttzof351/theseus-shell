//! Recover the original spelling of an argument. Never run the shell, expand
//! variables or use the unquoted words produced for completion.
use std::iter::Peekable;
use std::str::CharIndices;

pub(crate) fn last_argument(input: &str) -> Option<&str> {
    let mut chars = input.char_indices().peekable();
    let mut have_command = false;
    let mut argument = None;
    let mut redirect = false;
    let mut separated = false;

    while let Some(&(start, ch)) = chars.peek() {
        let rest = &input[start..];
        match ch {
            '#' => {
                chars.find(|&(_, c)| c == '\n');
                separated = true;
                continue;
            }
            '\\' if rest.starts_with("\\\n") => {
                chars.next();
                chars.next();
                continue;
            }
            '<' | '>' | '&'
                if !rest.starts_with("<(")
                    && !rest.starts_with(">(")
                    && (ch != '&' || rest.starts_with("&>")) =>
            {
                // A here-document body is data, not a command line.
                if redirect || (rest.starts_with("<<") && !rest.starts_with("<<<")) {
                    return None;
                }
                let op = ["<<<", "&>>", "&>", ">>", ">&", "<&", "<>", ">|", ">", "<"]
                    .into_iter()
                    .find(|op| rest.starts_with(op))?;
                chars.nth(op.len() - 1);
                redirect = true;
                continue;
            }
            ';' | '|' | '&' | '\n' => {
                separated = true;
                chars.next();
                continue;
            }
            c if c.is_whitespace() => {
                chars.next();
                continue;
            }
            '(' | ')' => return None,
            _ => {}
        }

        let end = word_end(&mut chars, input.len())?;
        if end == start {
            return None;
        }
        let word = &input[start..end];
        if separated {
            have_command = false;
            argument = None;
            separated = false;
        }
        if redirect {
            redirect = false;
        } else if input[end..].starts_with(['<', '>']) && word.bytes().all(|b| b.is_ascii_digit()) {
            // File descriptor in e.g. 2>errors.
        } else if have_command {
            argument = Some(word);
        } else if !word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        }) {
            have_command = true;
        }
    }
    if redirect { None } else { argument }
}

// Each nested substitution has its own quoting rules. Only top-level
// separators end the word. Byte offsets always come from char_indices.
fn word_end(chars: &mut Peekable<CharIndices<'_>>, len: usize) -> Option<usize> {
    let mut ends = Vec::new();
    while let Some(&(i, c)) = chars.peek() {
        let top = ends.last().copied();
        if top == Some(c) {
            ends.pop();
            chars.next();
            continue;
        }
        if top == Some('\'') {
            chars.next();
            continue;
        }
        if c == '\\' {
            chars.next();
            chars.next()?;
            continue;
        }
        let quoted = matches!(top, Some('"' | '`'));
        if c == '$' || (!quoted && matches!(c, '<' | '>')) {
            let mut lookahead = chars.clone();
            lookahead.next();
            let next = lookahead.next().map(|(_, c)| c);
            if next == Some('(') || (c == '$' && next == Some('{')) {
                ends.push(if next == Some('(') { ')' } else { '}' });
                *chars = lookahead;
                continue;
            }
        }
        if c == '`' || (!quoted && matches!(c, '\'' | '"')) {
            ends.push(c);
        } else if top == Some(')') && c == '(' {
            ends.push(')');
        } else if top.is_none() && super::is_shell_word_boundary(c) {
            return Some(i);
        }
        chars.next();
    }
    ends.is_empty().then_some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_source_spelling_and_nested_substitutions() {
        for arg in [
            r"My\ Documents/отчёт\ 1.txt",
            "'Мои файлы/猫'",
            r#""$HOME/one two""#,
            r"'it'\''s mine'",
            r"one\;\&two",
            r#"--name="first last""#,
            "''",
            "file#1",
            r"\#value",
            "a*b",
            "$(printf '%s' \"$(echo 'a ) b')\")",
            r#""$(echo "a b")""#,
            "${name:-default word}",
            "$((1 + (2 * 3)))",
            "<(echo a b)",
            "'first\nsecond'",
        ] {
            let command = format!("NAME=value echo first {arg} 2>log # ignored");
            assert_eq!(last_argument(&command), Some(arg), "{command}");
        }
    }

    #[test]
    fn skips_redirects_and_uses_the_final_simple_command() {
        for (cmd, arg) in [
            ("echo one; cat two | grep -F 'last word';", "'last word'"),
            ("one && two arg > out 2>&1", "arg"),
            ("echo last&>out", "last"),
            ("echo one\necho \\\n  two # comment\n", "two"),
            ("cat <input file.txt >>output", "file.txt"),
            ("echo 12 2>/dev/null", "12"),
        ] {
            assert_eq!(last_argument(cmd), Some(arg), "{cmd}");
        }
        for cmd in [
            "",
            "pwd",
            "A=1",
            "ls # comment",
            "cat <file",
            "cat <<EOF\nsome data\nEOF",
            "echo one | cat",
            "echo 'open",
            "echo $(open",
            "echo value >",
            "echo a\\",
        ] {
            assert_eq!(last_argument(cmd), None, "{cmd}");
        }
    }
}
