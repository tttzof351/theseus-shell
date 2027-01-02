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
as usual or ask the agent for help in your own words.

### Fix a build error

If `cargo check` fails, just type `fix this`. The agent sees
the command and its output, so you don’t need to paste the error message.

![After cargo check fails, Theseus changes "2" to 2 in src/main.rs and runs the program, which prints 120 minutes.](assets/fix-this.gif)

### Ask a question while tests run

Press **Enter** to send a [follow-up question](docs/CONFIG.md#follow-up-questions)
without stopping a running command. Here, the agent answers during a retry
and reports the result when the test finishes.

![During a five-second retry, the agent answers which test is running and then reports that delivery succeeded.](assets/follow-up.gif)

### Navigate and autocomplete

Type `cd thes` and press **Tab** to complete the path to a project you’ve visited before.
Inside the project, **Tab** completes Git commands and local branch names.
Press **→** to accept a gray suggestion from that directory’s command history.

![Theseus completes the path to theseus-shell, switches to feature/login and suggests cargo test --locked from the project’s history.](assets/navigate-and-autocomplete.gif)

### Work in your existing environment

Activate your virtual environment and export any variables your project needs.
Each command the agent runs [inherits your shell environment](docs/CONFIG.md#shell-context).
Here, both test runs use `.venv/bin/python` and see `APP_ENV=testing`.

![A sandbox test fails. Theseus changes the mailer’s APP_ENV check from "test" to "testing" and the same test passes.](assets/shell-environment.gif)

### Ask about command output

Run `du`, then ask what you can clean up. The agent sees the last command
and [up to 32 KiB of its output](docs/CONFIG.md#shell-context).

![Theseus identifies target/ as the largest directory and suggests previewing files with cargo clean --dry-run --verbose.](assets/command-output.gif)

### Find a command by its output

If you remember the error message, open [`/history`](docs/CONFIG.md#browse-history)
and press **Ctrl+F**. Type part of the message, then press **Ctrl+O** to
read the saved output without running the command again.

![Searching saved output for timeout finds the delivery log. The next line shows that the second attempt succeeded.](assets/search-output.gif)

### Switch workspaces in the same project

Each [workspace](docs/CONFIG.md#workspaces) has its own config, history and
agent sessions. Here, `/workspace work` changes `APP_ENV` from `local` to
`staging` while the shell stays in the same project directory.

![Running the same script in the shop directory shows localhost in the default workspace and the staging API in work.](assets/workspaces.gif)

### Customize terminal and message colors

Open [`/themes`](docs/CONFIG.md#themes) to preview terminal colors. Press
**Enter** to apply a theme, then keep its message backgrounds or pick
another set. Here, Sage pairs with Blossom.

![The user picks Sage for the terminal and Blossom for messages, then asks the agent to check a task list.](assets/themes.gif)

### Project-specific skills

Theseus lists available skills when you enter a project. Open `/skills`,
search for [rust-review](docs/SKILLS.md) and press **Enter** to add its
instructions to the conversation.

![The user filters the skills list and activates rust-review. The agent spots an unchecked unwrap() and suggests a test for invalid ports.](assets/project-skills.gif)

### Use Theseus in scripts

Use `-p` to run one request and exit. Add `--config` to use a
[different config file](docs/CONFIG.md#choose-a-config-file) for that invocation.

![Theseus reviews staged Rust code, then uses a CI config to find an available itoa update without changing Cargo.lock.](assets/use-in-scripts.gif)

```sh
theseus -p "Review the staged changes"
theseus --config ./ci.jsonc -p "Check for outdated dependencies"
```

## Documentation

- [Agent command security](docs/SECURITY.md) — execution without confirmation, permissions and how to disable tools
- [Configuration](docs/CONFIG.md) — OpenRouter, ChatGPT, Z.ai, Fireworks AI, LiteLLM, streaming and WebSearch
- [Agent Skills](docs/SKILLS.md) — project instructions, personal skills and `/skills`
- [MCP servers](docs/MCP.md)
- [Development](docs/DEV.md) — building from source, testing and releases
- [Demos](docs/DEMOS.md) — recording and checking the Usage GIFs
