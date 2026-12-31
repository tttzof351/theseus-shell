# Theseus-shell

![Theseus Logo](assets/theseus-logo-l5.png)

**Theseus-shell** is a Rust shell wrapper with an embedded LLM agent.

It runs regular shell commands through a PTY, keeps command input/output history,
and can switch from shell mode into agent-assisted workflows.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/tttzof351/theseus-shell/master/install.sh | bash
```

## Usage

Run `theseus` to get started. At the same prompt, you can run shell commands
as usual or ask the agent for help in your own words.

For example, if `cargo check` fails, just type `fix this`. The agent sees
the command and its output, so you don’t need to paste the error message.

![After cargo check fails, Theseus changes "2" to 2 in src/main.rs and runs the program, which prints 120 minutes.](assets/fix-this.gif)

*The model responses are scripted for this demo. Theseus edits the file and runs Cargo in a real terminal.*

## Documentation

- [Configuration](docs/CONFIG.md) — OpenRouter, ChatGPT, Z.ai, streaming and WebSearch
- [Agent Skills](docs/SKILLS.md) — project instructions, personal skills and `/skills`
- [MCP servers](docs/MCP.md)
- [Build from source](docs/BUILD.md)
- [Development guidelines](docs/GUIDELINES.md) — tests and releases
- [Project motivation](docs/MOTIVATION.md)
