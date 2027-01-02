# Agent command security

**By default, the agent can run shell commands with your account’s permissions
without asking for confirmation.** This applies both in an interactive session
and with `theseus -p`, including in CI. Theseus displays the command but does
not wait for you to approve it. A request to review code can lead to changes
even if you never typed a shell command yourself.

## What a command can do

Theseus checks whether the requested tool is enabled and parses its arguments.
When `bash` is enabled, the shell receives the command as a script. Theseus
does not filter command names, arguments, pipelines or redirections. It adds
no sandbox, project directory restriction, network policy or privilege drop.

A command can therefore modify or delete files outside the repository, use
credentials available to the process, contact remote services or start other
programs, subject to the permissions of the host environment. For example,
running a project’s tests can execute code from that project with access to
the same cloud credentials as your shell.

| Execution mode | What the command inherits |
| --- | --- |
| Interactive foreground | A fresh subshell with the directory, variables, functions, aliases and virtual environment captured when the agent task started. |
| Non-interactive (`-p`) | A separate shell for each call with the invocation’s working directory and environment. |
| Background (`background: true`) | A separate shell with the task’s working directory and exported environment. |

The [subshell](CONFIG.md#shell-context) keeps changes such as `cd` and
`export` local to the call. File changes and remote actions persist. Standard
input is closed or redirected from `/dev/null`, so a command that needs no
interactive input can proceed immediately. [Workspaces](CONFIG.md#workspaces)
separate settings and history but share the same operating system account.

## During and after execution

- A [follow-up question](CONFIG.md#follow-up-questions) leaves running tools
  active. At the Theseus prompt, **Ctrl+C** cancels the agent’s foreground
  work. While your own shell command owns the terminal, **Ctrl+C** goes
  to that command. Cancellation cannot undo a file change or recall a
  network request.
- [Parallel commands](CONFIG.md#parallel-tool-calls) share the filesystem.
  The model declares which calls are independent. Theseus does not check
  whether they touch the same files.
- After a [background launch](CONFIG.md#background-services) returns, cancelling
  a later request leaves the job running. Use `/ps` to list managed jobs,
  `/stop PID` to stop one or `/stop` to stop all in this instance. A process
  that leaves its process group can escape cleanup.

## What can leave the machine

Command results can go to your model provider. Even with `bash` disabled,
the [shell context](CONFIG.md#shell-context) sent with a question includes the
working directory and, when available, your last shell command, its status and
up to 32 KiB of output. The separate [`shell_history` tool](CONFIG.md#agent-access-to-shell-history)
can retrieve saved runs from the current directory across sessions.

Setting `shell_settings.tool_output_lines` to `0` only hides the terminal
preview. Command text and output may still appear in model requests,
temporary files, history and [session logs or exports](CONFIG.md#logs-and-saved-conversations).
Check these before sharing them.

## Reduce access

Edit `agent_settings.build_in_tools` in the [active config](CONFIG.md#choose-a-config-file).
Remove `bash` to disable the built-in shell tool. To keep only the local file
reader, replace the existing field inside `agent_settings` with this entry
and restart Theseus.

```jsonc
"build_in_tools": ["read_file"]
```

Use `[]` to disable all local built-in tools. This setting applies to the
agent. Commands you enter in [shell mode](CONFIG.md#shell-or-agent) still run.
Check the other access paths too.

- `read_file` can read files outside the project, including accessible config
  files. `write_file` and `edit_file` can change files without `bash`. Conversely,
  leaving `bash` enabled lets commands read and write files directly.
- [MCP servers](MCP.md) and [Tavily](CONFIG.md#websearch) are configured
  separately. Review local server startup commands and the permissions of
  remote tools. Only load config files you trust.
- Repository files, [skills](SKILLS.md), command output and web pages can
  contain instructions that influence the model. A prompt asking it to
  “only review” cannot enforce read-only access.

For untrusted projects, run Theseus under a restricted account or in an
isolated environment. Expose only the files, credentials and network access
the task needs. In CI, keep deployment credentials out of jobs that review
untrusted changes. See [OWASP’s guidance on excessive agency](https://genai.owasp.org/llmrisk/llm062025-excessive-agency/).
