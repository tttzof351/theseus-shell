//! Opt-in smoke test for the real macOS Terminal, including its OSC replies.
#![cfg(target_os = "macos")]

use std::{fs, io, process::Command};
use theseus::{agent::AgentConfig, terminal_renderer::TerminalColor::Rgb};

#[test]
#[ignore = "opens a new Terminal.app window and requires macOS Automation permission"]
fn exit_restores_terminal_app_colors() -> io::Result<()> {
    let home = std::env::temp_dir().join(format!("theseus-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&home)?;
    let result = (|| -> io::Result<_> {
        fs::create_dir(home.join("project"))?;
        let path = home.join(".theseus/config.jsonc");
        let mut settings = AgentConfig::load_or_create_at(&path)?.config;
        settings.shell_settings.appearance.terminal = [
            Some(Rgb(29, 48, 69)),
            Some(Rgb(233, 239, 245)),
            Some(Rgb(7, 89, 107)),
        ];
        settings.save_at(&path)?;
        Command::new("/usr/bin/osascript")
            .arg("tests/fixtures/terminal_app.applescript")
            .arg(&home)
            .arg(env!("CARGO_BIN_EXE_theseus"))
            .status()
    })();
    fs::remove_dir_all(&home)?;
    assert!(result?.success(), "Terminal.app smoke test failed");
    Ok(())
}
