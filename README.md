# Theseus-shell

![Theseus Logo](assets/theseus-logo-l5.png)

**Theseus-shell** is a rust shell wrapper with an embedded LLM agent.

It runs regular shell commands through a PTY, keeps command input/output history,
and can switch from shell mode into agent-assisted workflows.

If you are wondering why another agent should exist, the short motivation
is described in [docs/MOTIVATION.md](docs/MOTIVATION.md).

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/tttzof351/theseus-shell/master/install.sh | bash
```

## Build from source

The project ships a single application binary:

- `theseus` — the diff-rendered shell wrapper (entry point: `src/main.rs`).

The virtual-screen layout and physical terminal diff engine are part of the
application as the `src/terminal_renderer` module; they are not a separate
binary target. `Cargo.toml` declares only `theseus` under `[[bin]]`.

Useful cargo invocations:

```sh
# Build the complete workspace
cargo build --workspace

# Build only the production shell
cargo build --bin theseus

# Run the production shell in the foreground
cargo run --bin theseus

# Build a release version (optimized, stripped of debug info)
cargo build --workspace --release
# → target/release/theseus
```

## Tests

```sh
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features

# Real PTY recordings replayed through xterm.js (Node.js 22+ and Vim)
npm --prefix tests/xterm ci --ignore-scripts --no-audit --no-fund
npm --prefix tests/xterm test
```

See [the development guidelines](docs/GUIDELINES.md) for required checks, focused
runs, ignored tests, version/lock-file updates and releases. The
[xterm.js test guide](tests/xterm/README.md) describes its scenarios, failure
artifacts and replaying a recorded run.

## Shell usage

Regular input is executed as a shell command. Natural-language input is routed to
the agent when it does not look like a shell command. Use `/ask ...` to
explicitly talk to the agent.

During an agent request, Theseus keeps the editor responsive. You can prepare the
next input; Enter and pasted newlines do not submit it until the current operation
finishes. Ctrl+C cancels the operation while keeping that draft. Ctrl+L clears the
visible output without cancelling the request. PageUp/PageDown browse output and
End returns to the latest output; Up/Down still navigate input history.

Loading the model list in `/config` also keeps the editor responsive. Ctrl+C
cancels loading; a draft typed while waiting is preserved after cancellation or
after leaving the model picker.

Large Markdown documents are formatted in a background worker while the editor
and operation status continue updating. Cancelling `/resume` while it loads a
trajectory preserves the previous agent context.

Completed output enters terminal scrollback once; mutable previews stay in the
application's viewport. Shell commands retain ordinary PTY interaction, and their
main-screen output before and after a pager/TUI remains in the application history.

Agent bash output is saved in full to its tool log. The on-screen preview is
limited to 256 KiB per command and shows the log path when that limit is reached.

### Use a ChatGPT plan

OpenRouter remains the default. Eligible accounts can use
[Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source)
without an OpenAI API key or a Codex installation.

1. Run `/config` and select **ChatGPT accounts → Continue with ChatGPT**.
2. Choose **Sign in with browser** to authorize Theseus Shell on this machine.
   If the browser does not open, follow the local link in the terminal.
   For a server without a browser, choose **Sign in on another device** instead.
3. Select a model from the account's catalog. This starts a fresh agent context.
   The selection also applies to subsequent `theseus -p` calls.

For another device, scan the terminal QR code or press **Tab** to show the
link. Smaller terminals show the link automatically. After signing in, the
browser may fail to open `http://127.0.0.1:…/auth/callback`. Copy the entire
address from the address bar, including the query string. Paste it into the
hidden field in the **original terminal** and press **Enter** within five
minutes. Keep the link and redirect private. **Esc** or **Ctrl+C** cancels.
This method needs a way to paste the address back into the terminal.

Under `/config`, **ChatGPT accounts** lets you select a model for a signed-in
account, sign in again or sign out. **OpenRouter accounts** lets you set the
API key, select a model or switch back to the saved OpenRouter model. Browsing
a catalog or updating a key keeps the active provider unchanged. Signing out
clears the selected account's tokens and keeps its registration for reuse.
There is no automatic fallback to API-key billing. Check `/status` for the
provider and [ChatGPT usage settings](https://chatgpt.com/settings/usage) for
plan limits and any available credits.

Theseus stores OAuth tokens in **plain text** under `chatgpt_auth` in
`~/.theseus/config.jsonc`. Keep this file private and omit it from support logs.
Token refresh uses a temporary write lock and preserves existing file permissions.

### Provider settings and migration

`llm_request_settings.provider` selects `openrouter` or `chatgpt`. Each has its
own endpoint, retry count, connection timeout and stream idle timeout. The
following excerpt shows the default layout. Keep your existing headers and body
options when editing it.

```jsonc
"llm_request_settings": {
  "provider": "openrouter",
  "openrouter": {
    "base_url": "https://openrouter.ai/api/v1/chat/completions",
    "retries": 3,
    "connect_timeout_seconds": 30,
    "request_timeout_seconds": 180,
    "stream_idle_timeout_seconds": 60,
    "body": { "model": "openrouter/free", "stream": true },
    "header": { "Authorization": "", "Content-Type": "application/json" }
  },
  "chatgpt": {
    "base_url": "https://api.openai.com/v1/responses",
    "retries": 3,
    "connect_timeout_seconds": 30,
    "stream_idle_timeout_seconds": 60
  }
}
```

Selecting a ChatGPT model in `/config` adds `account` and `model` under
`chatgpt`. Theseus accepts only the exact [Responses API URL](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)
shown above for OAuth requests. ChatGPT always streams with `store: false`.
OpenRouter supports custom Chat Completions endpoints, headers and request bodies.

**Upgrading** — Close older Theseus sessions first. The first startup with a
flat config validates the conversion, saves the original as
`~/.theseus/config.jsonc.pre-providers.bak` and atomically replaces the config.
The backup contains credentials. Keep it private and remove it when you no
longer need to roll back.

### Streaming responses

New configurations enable `llm_request_settings.openrouter.body.stream` and set
both providers’ `stream_idle_timeout_seconds` to 60. For OpenRouter, edit
`body.stream` under `openrouter`, then restart Theseus or run `/reset`.

With `stream` absent or `false`, requests retain the JSON response path. Streaming
supports one choice (`n` absent or `1`); explicit `stream_options` are passed through.
An endpoint returning JSON to a streaming request is handled without a second request.

In the terminal, reasoning and formatted Markdown appear as they arrive, above the
existing spinner and editor. Tools run after Theseus validates the complete assistant
message at `[DONE]` for OpenRouter or `response.completed` for ChatGPT. Cancelled or interrupted streams retain their
visible prefix; they are not retried after semantic data has arrived.

For `stream: true`, there is no total request-duration limit.
`stream_idle_timeout_seconds` limits each wait for headers or more network data
and defaults to 60 seconds; it must be positive. Incoming chunks, including
keep-alive comments, reset that wait. The same policy applies if the endpoint
returns JSON to a streaming request. Waiting for output queue capacity does not
count as provider inactivity; cancellation remains available.
For JSON mode (`stream` absent or `false`), `request_timeout_seconds` still limits
the whole HTTP attempt, including output queue waits. Responses remain limited
to 8 MiB per unfinished SSE event and 32 MiB of accumulated message fields.

For pipes and headless mode (`theseus -p ...`), replaceable text is buffered until
its block finishes, then printed once without ANSI controls. Tool output lines
remain live. `/compact` uses streaming internally without displaying its summary.
Public `Agent::run` and `run_with_context` continue returning the complete String.
`/status` shows unavailable usage as `n/a` and marks incomplete totals as `partial`.
The last known context-token estimate is listed separately and still guards the
context limit when the current request has no usage.

To start Theseus automatically from `~/.zshrc`, guard it with
`THESEUS_ACTIVE` so commands executed by Theseus can still load your aliases
from `~/.zshrc` without recursively starting another wrapper:

```sh
if [[ -z "${THESEUS_ACTIVE:-}" ]]; then
  theseus
fi
```

Natural-language shell workflow:

![Natural language shell workflow](assets/largest_files.gif)

Multiline editor for shell commands:

![Multiline shell mode](assets/syntax_shell_mode.gif)

Agent-assisted repository inspection:

![Agent repo inspection](assets/agent_repo_inspection.gif)

## MCP servers

Theseus reads MCP server configuration from `~/.theseus/config.jsonc`.
Add servers under the top-level `mcp_servers` object. Each server id becomes
part of the public tool name exposed to the agent.

For example, [Tavily](https://www.tavily.com/) (around 1,000 free requests per month) can be added as a remote MCP server for web search, together with a local `pdf-mcp` server:

```jsonc
{
  ...
  "mcp_servers": {
    "tavily-remote-mcp": {
      "type": "http",
      "url": "https://mcp.tavily.com/mcp/?tavilyApiKey=<TAVILY_API_KEY>"
    },
    "pdf-mcp": {
      "command": "uvx",
      "args": ["pdf-mcp@1.14.0"],
      "env": {
        "PDF_MCP_CACHE_DIR": "~/.cache/pdf-mcp",
        "PDF_MCP_CACHE_TTL": "24"
      }
    }
  }
}
```

After updating the config, restart Theseus and run `/mcp` to check server status
and see the public tool names available to the agent.
