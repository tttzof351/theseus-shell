# MCP servers

Theseus reads MCP settings from the [workspace](CONFIG.md#workspaces) config or the file
[selected with `--config`](CONFIG.md#choose-a-config-file).
Add servers under the top-level `mcp_servers` object. Each server ID becomes
part of the public tool name exposed to the agent.

This example starts a local `pdf-mcp` server. Make sure `uvx` is on your
`PATH` and add the entry alongside any existing servers.

```jsonc
{
  "mcp_servers": {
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

For web search and page extraction, you can also configure
[WebSearch](CONFIG.md#websearch) directly with a Tavily API key.
