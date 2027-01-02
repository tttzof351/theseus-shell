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

### Ask a question while tests run

Press **Enter** to send a [follow-up question](docs/CONFIG.md#follow-up-questions)
without stopping a running command. Here, the agent answers during a retry
and reports the result when the test finishes.

| Light | Dark |
| :---: | :---: |
| [![During a five-second retry, the agent answers which test is running and then reports that delivery succeeded.](assets/follow-up.gif)](assets/follow-up.gif) | [![During a five-second retry, the agent answers which test is running and then reports that delivery succeeded.](assets/follow-up-dark.gif)](assets/follow-up-dark.gif) |

[Browse all 10 demos in light and dark themes](docs/DEMOS.md#gallery)

## Documentation

- [Agent command security](docs/SECURITY.md) — execution without confirmation, permissions and how to disable tools
- [Configuration](docs/CONFIG.md) — OpenRouter, ChatGPT, Z.ai, Fireworks AI, LiteLLM, streaming and WebSearch
- [Agent Skills](docs/SKILLS.md) — project instructions, personal skills and `/skills`
- [MCP servers](docs/MCP.md)
- [Development](docs/DEV.md) — building from source, testing and releases
- [Demos](docs/DEMOS.md) — gallery, local site preview and recording instructions
