# Getting started

Theseus gives each terminal tab its own AI agent. You can run a shell command,
ask about its output and continue working at the same prompt.

## Install Theseus

On macOS or Linux, run the [installer](../install.sh) in your terminal.

```sh
curl -fsSL https://raw.githubusercontent.com/tttzof351/theseus-shell/master/install.sh | bash
```

Start Theseus in a project directory. If your shell can’t find `theseus`,
add `~/.local/bin` to your `PATH` or run `~/.local/bin/theseus` directly.

```sh
theseus
```

### Start automatically with zsh

To start Theseus when you open an interactive zsh terminal, add this to
`~/.zshrc` after any lines that configure your `PATH`:

```zsh
if [[ -o interactive && -t 0 && -t 1 && -z "${THESEUS_ACTIVE:-}" ]] && (( $+commands[theseus] )); then
    theseus
fi
```

The terminal and command checks skip automatic startup when there is no
terminal or `theseus` is not on `PATH`. `THESEUS_ACTIVE` prevents another
instance from starting inside Theseus. The change applies to new zsh sessions;
exiting Theseus returns you to the original shell.

## Connect a model

Open `/config` and choose **Model providers**. Follow the setup steps for your
provider, then select a model and confirm whether it supports [image input](PROVIDERS.md#image-input).
Run `/status` to check your selection.
See [Model providers](PROVIDERS.md) for setup instructions and supported accounts.

**By default, the agent can run commands without confirmation.** Review
[what the agent can access](SECURITY.md) before using it in a project.

## Try the prompt

Run `ls -la` in a directory you’re comfortable sharing with your model
provider. Then ask `/ask Which of these files are hidden?` The agent receives
the [last command and its output](CONFIG.md#shell-context) with your question.

Press **Ctrl+G** to [switch between shell and agent](CONFIG.md#shell-or-agent)
before submitting a draft. Type `/help` to see the available commands or
`/exit` to return to your original shell.

## Explore the shell

- Use [Tab completion](CONFIG.md#tab-completion) for paths, commands and Git branches.
- Search [command history](CONFIG.md#browse-history) with **Ctrl+R**.
- Choose [terminal colors](CONFIG.md#themes) with `/themes`.
- Separate projects with [workspaces](CONFIG.md#workspaces).
