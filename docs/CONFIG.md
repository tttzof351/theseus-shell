# Configuration

Run `/config` to choose a provider, select a model or set up [WebSearch](#websearch).
Theseus uses `~/.theseus/config.jsonc` by default. The examples below show
individual sections of that file. Keep your other settings when editing it.
See [MCP servers](MCP.md) to connect external tools.

## Choose a config file

Pass `--config` with an existing JSON or JSONC file for one invocation.

```sh
theseus --config ./project.jsonc
theseus --config ~/.theseus/ci.jsonc -p 'Review the staged changes'
theseus --prompt 'Summarize this repository' --config=./project.jsonc
```

The prompt flags `-p`, `--p` and `--prompt` are equivalent. For a shell command,
put `--config` before the command name. Relative paths resolve from the launch
directory and stay fixed after `cd`.

The selected file supplies all settings, including WebSearch, MCP and ChatGPT
accounts. Changes from `/config` and OAuth token refreshes go to that file.
`/reset` reloads it. Logs and command history remain under `~/.theseus/`.

Theseus creates the default file on first use. If you explicitly select a
missing or invalid file, it exits with code 2 and reports the error on stderr.
It never falls back to the default config. Keep files with credentials out of Git.

## OpenRouter

OpenRouter is the default provider. In `/config`, choose **OpenRouter accounts**,
then **Set API key**. Use **Select model** to choose a model or **Switch back
to OpenRouter** to reuse your saved model. Updating the key or browsing a
catalog leaves the active provider unchanged. Check `/status` to see which
provider is active.

## Use a ChatGPT plan

Eligible accounts can use
[Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source)
without an OpenAI API key or a Codex installation.

1. Run `/config` and select **ChatGPT accounts → Continue with ChatGPT**.
2. Choose **Sign in with browser** to authorize Theseus Shell on this machine.
   If the browser does not open, follow the local link in the terminal.
   For a server without a browser, choose **Sign in on another device** instead.
3. Select a model from the account's catalog. This starts a fresh agent context.
   The selection also applies to subsequent `theseus -p` calls using the same file.

For another device, scan the terminal QR code or press **Tab** to show the
link. Smaller terminals show the link automatically. After signing in, the
browser may fail to open `http://127.0.0.1:…/auth/callback`. Copy the entire
address from the address bar, including the query string. Paste it into the
hidden field in the **original terminal** and press **Enter** within five
minutes. Keep the link and redirect private. **Esc** or **Ctrl+C** cancels.
This method needs a way to paste the address back into the terminal.

In **ChatGPT accounts**, you can change models, sign in again or sign out.
Signing out clears the selected account's tokens and keeps its registration
for reuse. There is no automatic fallback to API-key billing. Check
[ChatGPT usage settings](https://chatgpt.com/settings/usage) for plan limits
and available credits.

Theseus stores OAuth tokens in **plain text** under `chatgpt_auth` in the active
config file. Keep this file private and omit it from support logs.
Token refresh uses a temporary write lock and preserves existing file permissions.

## Provider settings and migration

`llm_request_settings.provider` selects `openrouter` or `chatgpt`. Each has its
own endpoint, retry count, connection timeout and stream idle timeout. The
following excerpt shows the default layout. Keep your existing headers and body
options when editing it.

```jsonc
{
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
}
```

Selecting a ChatGPT model in `/config` adds `account` and `model` under
`chatgpt`. Theseus accepts only the exact [Responses API URL](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)
shown above for OAuth requests. ChatGPT always streams with `store: false`.
OpenRouter supports custom Chat Completions endpoints, headers and request bodies.

**Upgrading** — Close older Theseus sessions first. The first startup with a
flat config validates the conversion, saves a backup next to the selected file
with the suffix `.pre-providers.bak` and atomically replaces the config.
The backup contains credentials. Keep it private and remove it when you no
longer need to roll back.

## Streaming responses

New configurations enable `llm_request_settings.openrouter.body.stream` and set
both providers’ `stream_idle_timeout_seconds` to 60. For OpenRouter, edit
`body.stream` under `openrouter`, then restart Theseus or run `/reset`.

With `stream` absent or `false`, requests retain the JSON response path. Streaming
supports one choice (`n` absent or `1`) and passes through explicit `stream_options`.
An endpoint returning JSON to a streaming request is handled without a second request.

In the terminal, reasoning and formatted Markdown appear as they arrive, above the
existing spinner and editor. Tools run after Theseus validates the complete assistant
message at `[DONE]` for OpenRouter or `response.completed` for ChatGPT. Cancelled or interrupted streams retain their
visible prefix. Theseus stops retrying once it receives semantic data.

For `stream: true`, there is no total request-duration limit.
`stream_idle_timeout_seconds` limits each wait for headers or more network data
and defaults to 60 seconds. It must be positive. Incoming chunks, including
keep-alive comments, reset that wait. The same policy applies if the endpoint
returns JSON to a streaming request. Waiting for output queue capacity does not
count as provider inactivity. Cancellation remains available.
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

## WebSearch

Open `/config` → **WebSearch** and paste a [Tavily API key](https://app.tavily.com/).
The next request can use both tools with either OpenRouter or ChatGPT.
Leave the key blank and press Enter to disable them. Esc cancels the edit.

Run `/status` to check the **web search** row. It shows `enabled (Tavily)`
when a key is configured and `disabled` otherwise. This check runs locally
without contacting Tavily or displaying the key.

- `web_search` uses [Tavily Search](https://docs.tavily.com/documentation/api-reference/endpoint/search)
  to return titles, links and snippets. The default is five results.
- `web_extract` uses [Tavily Extract](https://docs.tavily.com/documentation/api-reference/endpoint/extract)
  to read one public page as Markdown.

Theseus sends search queries and page URLs directly to Tavily. Results enter the
model context. Keep private data out of queries and URLs. The API key is stored
in plain text in the optional top-level `web_search` section of the active config.

```jsonc
{
  "web_search": {
    "tavily_api_key": ""
  }
}
```

No MCP server or edits to `agent_settings.build_in_tools` are required.
If you previously configured Tavily through MCP, disable that [MCP server](MCP.md) to avoid
duplicate tools and MCP discovery for it.
