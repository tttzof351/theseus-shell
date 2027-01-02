# Theseus-shell

![Theseus Logo](assets/theseus-logo-l5.svg)

**Theseus-shell** is a Rust shell wrapper with an embedded LLM agent.

It runs regular shell commands through a PTY, keeps command input/output history,
and can switch from shell mode into agent-assisted workflows.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/tttzof351/theseus-shell/master/install.sh | bash
```

## Usage

Run `theseus` to get started. At the same prompt, you can run shell commands
as usual or ask the agent for help in your own words. Select any recording
to view it at full size.

### Fix a build error

If `cargo check` fails, just type `fix this`. The agent sees
the command and its output, so you don’t need to paste the error message.

| Light | Dark |
| :---: | :---: |
| [![After cargo check fails, Theseus changes "2" to 2 in src/main.rs and runs the program, which prints 120 minutes.](assets/fix-this.gif)](assets/fix-this.gif) | [![After cargo check fails, Theseus changes "2" to 2 in src/main.rs and runs the program, which prints 120 minutes.](assets/fix-this-dark.gif)](assets/fix-this-dark.gif) |

[Browse all 10 demos in light and dark themes on the website](https://tttzof351.github.io/theseus-shell/#demos)

## Documentation

- [Agent command security](docs/SECURITY.md) — execution without confirmation, permissions and how to disable tools
- [Model providers](docs/PROVIDERS.md) — OpenRouter, ChatGPT, Z.ai, Fireworks AI, LiteLLM, MiniMax M Plan and Custom
- [Configuration](docs/CONFIG.md) — workspaces, shell settings, streaming and WebSearch
- [Agent Skills](docs/SKILLS.md) — project instructions, personal skills and `/skills`
- [MCP servers](docs/MCP.md)
- [Development](docs/DEV.md) — building from source, testing and releases
- [Demos](docs/DEMOS.md) — gallery, local site preview and recording instructions
