# Model providers

Open `/config` and choose **Model providers** to connect a provider or manage
its credentials. OpenRouter is the default.

| Provider | What you need |
| --- | --- |
| [OpenRouter](#openrouter) | An OpenRouter API key |
| [ChatGPT](#chatgpt) | An eligible ChatGPT account |
| [Z.ai](#zai) | A GLM Coding Plan API key |
| [Fireworks AI](#fireworks-ai) | A Fireworks API key or Fire Pass key |
| [LiteLLM](#litellm) | Your gateway’s API base URL and virtual key |
| [MiniMax M Plan](#minimax-m-plan) | An international M Plan subscription key |
| [Custom](#custom) | A full Chat Completions URL and model ID |

## Select a model

Select a model and press **Enter**. Theseus asks whether the model supports
images. Choose **Yes** or **No** and press **Enter** to save both choices.
To change models later, open `/config` and choose **Select model**.
**Esc** or **Ctrl+C** at either step keeps the previous provider, account,
model and image setting.
OpenRouter, Z.ai, Fireworks AI and MiniMax M Plan save key updates immediately.
LiteLLM and Custom save connection details when you confirm the image setting.

Changing the provider, account, model, image setting or Custom request options
starts a new conversation. Confirming the same selection preserves the current one. Use `/status` to check the result.
For providers that require an API key, removing the key leaves the provider
selected without access until you reconnect or choose another provider.

OpenRouter, Z.ai, Fireworks AI, LiteLLM and MiniMax M Plan load models when
you open the picker. Theseus caches results for an hour. Z.ai, Fireworks AI
and MiniMax M Plan cache models per key.
LiteLLM caches them per gateway URL and key. If the service is unavailable,
the picker labels any stale results. To use an unlisted model, type or paste
its full ID and press **Enter** when **Use custom model ID** appears. An existing
selection remains available even if the catalog omits it. Startup and `-p` use
the saved model directly.

## Image input

Choose **Yes — Enable image input** to let the agent use `read_file` to send
local JPEG, PNG and WebP images to the model. Choose **No — Text only** if
the model or gateway cannot accept images. The picker suggests **Yes** when
the catalog reports image support. Otherwise it suggests **No**. You can
override the suggestion. Selecting the same model again restores your choice.

Each provider stores one model and one `image_input` flag. For example, set
`llm_request_settings.chatgpt.image_input` to `true` to enable images for the
selected ChatGPT model. If you edit the model ID by hand, check this flag too.
Theseus uses it locally and keeps it out of the request body.

The **image input** row in `/status` shows `disabled` or the maximum image
dimensions, for example `enabled (640×640)`. Theseus preserves the aspect
ratio and sends a JPEG. To adjust the limits for all providers, set
`agent_settings.image_input.max_width` and `max_height` to values from
1 to 4096 pixels. Both default to 640.

## OpenRouter

Choose **Model providers → OpenRouter**
and enter your API key, then select a model. If a key is already saved,
choose **Use saved API key**, **Update API key** or **Remove API key**.

## ChatGPT

Eligible accounts can use
[Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source)
without an OpenAI API key or a Codex installation.

1. Run `/config` and select **Model providers → ChatGPT → Add account**.
2. Choose **Sign in with browser** to authorize Theseus Shell on this machine.
   If the browser does not open, follow the local link in the terminal.
   For a server without a browser, choose **Sign in on another device** instead.
3. Select a model from the account's catalog.
   The selection also applies to subsequent `theseus -p` calls using the same file.

For another device, scan the terminal QR code or press **Tab** to show the
link. Smaller terminals show the link automatically. After signing in, the
browser may fail to open `http://127.0.0.1:…/auth/callback`. Copy the entire
address from the address bar, including the query string. Paste it into the
hidden field in the **original terminal** and press **Enter** within five
minutes. Keep the link and redirect private. **Esc** or **Ctrl+C** cancels.
This method needs a way to paste the address back into the terminal.

In **Model providers → ChatGPT**, select a saved account to open its model list.
You can also sign in again or sign out.
Signing out clears the selected account's tokens and keeps its registration
for reuse. There is no automatic fallback to API-key billing. Check
[ChatGPT usage settings](https://chatgpt.com/settings/usage) for plan limits
and available credits.

Theseus stores OAuth tokens in **plain text** under `chatgpt_auth` in the active
config file. Keep this file private and omit it from support logs.
Token refresh uses a temporary write lock and preserves existing file permissions.

## Z.ai

1. Get a [Z.ai API key](https://z.ai/manage-apikey/apikey-list) for your GLM Coding Plan.
2. Choose **Model providers → Z.ai** in `/config`. Paste the key and press **Enter**.
   Theseus masks the input and saves the key in plain text in the selected config.
   If a key is already saved, choose **Use saved API key** or **Update API key**.
3. Select a model from the Coding Plan catalog.

Theseus uses the [Coding Plan Chat Completions endpoint](https://docs.z.ai/devpack/tool/others)
for interactive and `-p` requests. It never follows redirects or switches to the
general API when a request fails.

## Fireworks AI

1. Create a [Fireworks API key](https://app.fireworks.ai/api-keys).
2. In `/config`, choose **Model providers → Fireworks AI** and paste the key.
   Theseus masks it on screen and stores it in the selected config file.
3. Select a model and confirm image input for interactive and `-p` requests.
   Use **Select model** to change it later. Check the active model with `/status`.

The picker skips models that Fireworks marks as incompatible with chat or
tool calls. You can also enter a custom deployment ID.
For a [Fire Pass key](https://docs.fireworks.ai/firepass) (`fpk_…`), use a
router enabled for your pass. If catalog access is restricted, enter the full
`accounts/fireworks/routers/…` ID from the Fire Pass page.

Theseus sends streaming requests directly to the
[Fireworks Chat Completions endpoint](https://docs.fireworks.ai/getting-started/quickstart).

## LiteLLM

1. Open `/config` and choose **Model providers → LiteLLM**.
2. Enter your gateway’s API base URL, for example `https://gateway.example/proxy/v1`.
   If you use OpenCode, copy `provider.litellm.options.baseURL` from its config.
   Include any path prefix and version your gateway requires. Theseus accepts
   HTTP and HTTPS URLs without embedded credentials, query parameters or fragments.
3. Paste your [LiteLLM virtual key](https://docs.litellm.ai/docs/proxy/user_keys).
   Theseus sends it as a Bearer token to both endpoints.
4. Search the model list and press **Enter** to select a model. If the gateway
   restricts the list (HTTP 403), enter the full model ID manually. An HTTP 401
   stops setup and leaves your saved connection unchanged.

For the example above, Theseus loads models with `GET /proxy/v1/models` and
streams responses with `POST /proxy/v1/chat/completions`. Both interactive
requests and `-p` use the saved model. To switch models, use **Select model**.

Set `llm_request_settings.litellm.body.stream_options.include_usage` in `config.jsonc` to match
your gateway. Restart Theseus or run `/reset` after editing the file.

| Value | What Theseus sends |
| --- | --- |
| `true` (default) | `"stream_options": {"include_usage": true}` requests usage in the final chunk. |
| `false` | `"stream_options": {"include_usage": false}` asks the gateway to omit usage. |
| `null` | Omits `include_usage`. If no other stream options remain, Theseus omits `stream_options` entirely. |

Theseus moves the previous LiteLLM `include_usage` setting into
`body.stream_options` and defaults to `true` when the setting is missing.
If the gateway omits usage, `/status` shows unavailable metrics as `n/a`.
Automatic compaction uses the last known context size when available.

Return to **Model providers → LiteLLM** to update the key or change gateways.
Changing the gateway URL resets the request body and headers to LiteLLM
defaults, requires a fresh key and starts a new conversation. Entering the
same API root with or without `/chat/completions` keeps your options.
Updating only the key and confirming the same model preserves the conversation.

## MiniMax M Plan

1. Get an [M Plan API key](https://platform.minimax.io/docs/m-plan/other-tools)
   for the international service. The [key determines billing](https://platform.minimax.io/docs/m-plan/faq).
2. In `/config`, choose **Model providers → MiniMax M Plan** and paste the key.
   Theseus masks it on screen and saves it in plain text in the workspace’s `config.jsonc`.
3. Select a model such as `MiniMax-M4` and confirm whether it accepts images.
   Check the active provider and model with `/status`.

The picker reads the [model catalog](https://platform.minimax.io/docs/api-reference/models/openai/list-models)
and skips the pay-as-you-go-only model `MiniMax-M4-Highspeed`. If the key lacks
catalog access, enter the full model ID manually.

Theseus uses the [Chat Completions API](https://platform.minimax.io/docs/api-reference/text-openai-api)
at `api.minimax.io`. It preserves `reasoning_content` across tool calls and
requests token usage by default. To change this, edit
[`body.stream_options.include_usage`](CONFIG.md#streaming-responses).

## Custom

Choose **Model providers → Custom** for a local server or gateway that accepts
OpenAI-compatible Chat Completions requests.

1. Enter the full HTTP or HTTPS endpoint, including the path. Theseus sends
   requests to this exact URL. It does not append a path or query a model catalog.
2. Paste a Bearer token or press **Enter** to skip it.
3. Enter the model ID, then confirm the image setting to activate the connection.

To use other authentication headers or model options, edit
`llm_request_settings.custom` in your active `config.jsonc`. This example
sends the API key in `X-Api-Key` and requests token usage in the final
streaming chunk through `body.stream_options`.

```jsonc
{
  "base_url": "https://gateway.example/v1/chat/completions",
  "image_input": false,
  "header": {
    "X-Api-Key": "YOUR_GATEWAY_KEY",
    "X-Project": "my-project"
  },
  "body": {
    "model": "your-model-id",
    "stream": true,
    "stream_options": {
      "include_usage": true
    },
    "temperature": 0.2
  }
}
```

Custom defaults to `"include_usage": null` under `body.stream_options`.
Theseus omits this field from the request until you set it to `true` or
`false`. Other options are preserved. If no options remain, Theseus omits
`stream_options` entirely.

Set `llm_request_settings.provider` to `"custom"` if you configure it by hand.
Restart Theseus or run `/reset` to reload the file. Theseus supplies the
conversation in `messages` and the available tools in `tools`.

**Use saved endpoint** keeps your headers and body options when you select
a different model. **Update Bearer token** changes the `Authorization` header.
Press **Enter** with an empty token to remove it. **Change endpoint** resets
the headers and body when you enter a different URL. When editing the URL by
hand, replace the credentials and private options yourself.

## Provider settings

`llm_request_settings.provider` selects `openrouter`, `chatgpt`, `zai`, `fireworks`, `litellm`, `minimax` or `custom`.
New configs include every provider section. You can remove any inactive
section from `config.jsonc`. Theseus adds it back when you save settings for
that provider in `/config`. If the selected section is missing, Theseus
reports the missing path at startup or when switching workspaces. A failed
switch leaves the current workspace active.

Each provider has its own request template, retry count and timeouts.
The picker reads and writes the model ID at `body.model` for every provider.
Use `header` for inference headers and `body` for model options. Theseus fills in
`messages` (Chat Completions) or `input` (ChatGPT) and the available `tools`
on each request. Catalog lookups and sign-in use separate requests.

OpenRouter, Z.ai, Fireworks AI, LiteLLM and MiniMax M Plan store the API key as
`"Authorization": "Bearer YOUR_KEY"` in `header`. Removing a key clears that
value. When Theseus loads an older config, it moves provider-level `model` and
`api_key` fields into the template. If a model or key appears in both
locations, Theseus reports the conflict and leaves the file unchanged.

See [Streaming responses](CONFIG.md#streaming-responses) for timeout behavior.

The following excerpt shows the default layout in
[`config.jsonc`](CONFIG.md#choose-a-config-file). Keep your existing headers
and body options when editing it.

```jsonc
{
  "llm_request_settings": {
    "provider": "openrouter",
    "openrouter": {
      "image_input": false,
      "base_url": "https://openrouter.ai/api/v1/chat/completions",
      "retries": 3,
      "connect_timeout_seconds": 30,
      "request_timeout_seconds": 180,
      "stream_idle_timeout_seconds": 60,
      "body": {
        "model": "", "stream": true, "tool_choice": "auto",
        "parallel_tool_calls": true, "include_reasoning": true, "max_tokens": 16384
      },
      "header": { "Authorization": "", "Content-Type": "application/json" }
    },
    "custom": {
      "image_input": false,
      "base_url": "",
      "retries": 3,
      "connect_timeout_seconds": 30,
      "request_timeout_seconds": 180,
      "stream_idle_timeout_seconds": 60,
      "body": {
        "model": "",
        "stream": true,
        "stream_options": { "include_usage": null }
      },
      "header": {}
    },
    "chatgpt": {
      "image_input": false,
      "base_url": "https://api.openai.com/v1/responses",
      "header": { "Content-Type": "application/json" },
      "body": {
        "model": "", "stream": true, "store": false,
        "include": ["reasoning.encrypted_content"]
      },
      "retries": 3,
      "connect_timeout_seconds": 30,
      "request_timeout_seconds": 180,
      "stream_idle_timeout_seconds": 60
    },
    "zai": {
      "image_input": false,
      "base_url": "https://api.z.ai/api/coding/paas/v4/chat/completions",
      "models_url": "https://api.z.ai/api/coding/paas/v4/models",
      "body": {
        "model": "", "stream": true, "tool_stream": true,
        "thinking": { "type": "enabled", "clear_thinking": false }
      },
      "header": { "Authorization": "", "Content-Type": "application/json" },
      "retries": 3,
      "connect_timeout_seconds": 30,
      "request_timeout_seconds": 180,
      "stream_idle_timeout_seconds": 60
    },
    "minimax": {
      "image_input": false,
      "base_url": "https://api.minimax.io/v1/chat/completions",
      "models_url": "https://api.minimax.io/v1/models",
      "body": {
        "model": "", "stream": true,
        "stream_options": { "include_usage": true }
      },
      "header": { "Authorization": "", "Content-Type": "application/json" },
      "retries": 3,
      "connect_timeout_seconds": 30,
      "request_timeout_seconds": 180,
      "stream_idle_timeout_seconds": 60
    },
    "fireworks": {
      "image_input": false,
      "base_url": "https://api.fireworks.ai/inference/v1/chat/completions",
      "models_url": "https://api.fireworks.ai/inference/v1/models",
      "body": { "model": "", "stream": true },
      "header": { "Authorization": "", "Content-Type": "application/json" },
      "retries": 3,
      "connect_timeout_seconds": 30,
      "request_timeout_seconds": 180,
      "stream_idle_timeout_seconds": 60
    },
    "litellm": {
      "image_input": false,
      "body": {
        "model": "", "stream": true,
        "stream_options": { "include_usage": true }
      },
      "base_url": "",
      "header": { "Authorization": "", "Content-Type": "application/json" },
      "retries": 3,
      "connect_timeout_seconds": 30,
      "request_timeout_seconds": 180,
      "stream_idle_timeout_seconds": 60
    }
  }
}
```

The OpenRouter, Z.ai, Fireworks AI and MiniMax M Plan URLs are fixed.
If no model is set, choose one in `/config` before sending a request.

Selecting a ChatGPT model in `/config` sets `chatgpt.account` and
`chatgpt.body.model`. Theseus accepts only the exact [Responses API URL](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)
shown above for inference and does not follow redirects. Theseus adds the
OAuth token at request time. Keep `Authorization`, `Proxy-Authorization`,
`Host` and `Cookie` out of `chatgpt.header`. For ChatGPT, Theseus requires `stream: true`,
`store: false` and `reasoning.encrypted_content` in `include` to carry reasoning
between tool calls.
