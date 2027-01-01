//! Renders the info screen shown at application startup and when the user runs
//! `/help`. This is the single source of truth used by the diff-rendered
//! application for both displays, so they cannot drift apart.

use crate::commands::{VERSION, slash_commands};
use crate::common::system_tools::{SearchToolAvailability, search_tool_availability};
use crate::input::{BoxOptions, colorize_nested, wrap_in_box};
use unicode_width::UnicodeWidthStr;

const INFO_BOX_MAX_WIDTH: usize = 58;
const INFO_BOX_BORDER_COLOR: &str = "orange";

/// Build the colored, boxed info screen. The returned string ends with a
/// trailing blank line so the next prompt or output starts on its own line.
pub fn render_info() -> String {
    render_info_with_config("~/.theseus/config.jsonc", "~/.theseus/logs", true)
}

pub(crate) fn display_path(path: &str) -> String {
    let mut path = path.replace(|c: char| c.is_control() || c == '<', "?");
    // A long path without spaces would widen every line of the welcome box.
    if path.width() > INFO_BOX_MAX_WIDTH {
        let mut start = path.len();
        for (index, _) in path.char_indices().rev() {
            if path[index..].width() >= INFO_BOX_MAX_WIDTH {
                break;
            }
            start = index;
        }
        path = format!("…{}", &path[start..]);
    }
    path
}

pub(crate) fn render_info_with_config(path: &str, logs: &str, autosuggestions: bool) -> String {
    let path = display_path(path);
    let logs = display_path(logs);
    let command_help = slash_commands()
        .iter()
        .map(|command| {
            format!(
                "<bold>{:<10}</bold> — {}",
                command.name, command.description
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let hint = if autosuggestions {
        "<bold>Inline autosuggestions from history</bold>\n\
         <bold>→</bold> accept all · <bold>Alt+→</bold> accept word · <bold>Esc</bold> dismiss"
    } else {
        "<bold>Inline autosuggestions</bold> disabled\n\
         Set shell_settings.autosuggestions to true to enable."
    };

    let mut sections = vec![
        format!(
            "<bold><green>Theseus shell wrapper (v{})</green></bold>",
            VERSION
        ),
        command_help,
        format!(
            "{hint}\n<bold>Ctrl+G</bold> switch route · <green>shell</green> / <cyan>agent</cyan>"
        ),
        format!("<cyan>{path}</cyan>\n<cyan>{logs}</cyan>"),
    ];

    if let Some(tips) = missing_search_tool_tips(search_tool_availability()) {
        sections.push(tips);
    }

    let content = sections.join("\n\n");

    let boxed = wrap_in_box(
        &content,
        BoxOptions {
            max_width: INFO_BOX_MAX_WIDTH,
            border_color: Some(INFO_BOX_BORDER_COLOR.to_string()),
            has_tags: true,
        },
    );

    format!("{}\n\n", colorize_nested(&boxed))
}

fn missing_search_tool_tips(availability: SearchToolAvailability) -> Option<String> {
    match (availability.rg, availability.jq) {
        (true, true) => None,
        (false, false) => Some(
            "<bold>TIPS</bold>\n\
             <bright-black>Install <bold>ripgrep (rg)</bold> for fast project search.</bright-black>\n\
             <bright-black>Install <bold>jq</bold> for JSON filtering.</bright-black>"
                .to_string(),
        ),
        (false, true) => Some(
            "<bold>TIPS</bold>\n\
             <bright-black>Install <bold>ripgrep (rg)</bold> for faster text and file search.</bright-black>"
                .to_string(),
        ),
        (true, false) => Some(
            "<bold>TIPS</bold>\n\
             <bright-black>Install <bold>jq</bold> for JSON filtering and transformation.</bright-black>"
                .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::slash_commands;

    #[test]
    fn help_reports_disabled_suggestions_instead_of_inactive_shortcuts() {
        let rendered = render_info_with_config("custom.jsonc", "logs", false);
        assert!(rendered.contains("shell_settings.autosuggestions"));
        assert!(rendered.contains("custom.jsonc"));
        assert!(!rendered.contains("Alt+→"));
    }

    #[test]
    fn render_info_mentions_every_slash_command() {
        let rendered = render_info();

        for spec in slash_commands() {
            assert!(
                rendered.contains(spec.name),
                "render_info output is missing slash command {}",
                spec.name
            );
        }
    }

    #[test]
    fn render_info_uses_the_package_version() {
        let rendered = render_info();

        assert!(
            rendered.contains(&format!("(v{VERSION})")),
            "render_info output should embed the package version"
        );
    }

    #[test]
    fn long_config_path_keeps_filename_inside_the_info_box() {
        let path = format!("/home/{}/project.jsonc", "界".repeat(80));
        let rendered = render_info_with_config(&path, "logs", true);
        assert!(rendered.contains("…") && rendered.contains("/project.jsonc"));
        assert!(!rendered.contains("~/.theseus/config.jsonc"));
        for line in rendered.lines() {
            assert!(crate::input::strip_ansi_codes(line).width() <= INFO_BOX_MAX_WIDTH + 4);
        }
    }

    #[test]
    fn render_info_is_wrapped_in_a_box() {
        let rendered = render_info();

        assert!(rendered.contains('╭'), "expected top-left box border");
        assert!(rendered.contains('╯'), "expected bottom-right box border");
    }
}
