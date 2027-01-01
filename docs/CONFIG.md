# Configuration

Run `/config` to see your current model, LLM provider and search provider.

- **Select model** opens the current provider’s model list.
- **Model providers** lets you connect OpenRouter, ChatGPT, Z.ai, Fireworks AI or [LiteLLM](#litellm) and manage credentials.
- **Web search providers** lets you configure or disable [WebSearch](#websearch).

After entering an API key, choosing a saved key or signing in, select a model
to activate the connection. Press **Enter** to accept the highlighted model.
**Esc** or **Ctrl+C** in the model list leaves the provider, account and model
unchanged. OpenRouter, Z.ai and Fireworks save key updates immediately.
LiteLLM saves the gateway URL and key together when you select a model.

Changing the provider, account or model starts a new conversation. Confirming
the same selection preserves the current one. Use `/status` to check the result.
Removing the selected provider’s key leaves it selected without access until
you reconnect or choose another provider.

OpenRouter, Z.ai, Fireworks AI and LiteLLM load models when you open the picker.
Theseus caches results for an hour. Z.ai and Fireworks cache models per key.
LiteLLM caches them per gateway URL and key. If the service is unavailable,
the picker labels any stale results. To use an unlisted model, type or paste
its full ID and press **Enter** when **Use custom model ID** appears. An existing
selection remains available even if the catalog omits it. Startup and `-p` use
the saved model directly.

## Workspaces

Use `/workspace` to search, create, switch, rename or delete workspaces.
For example, create `work` and enter `/workspace work`. The prompt now shows
`[work]` and new Theseus processes start in `work` from any directory. Other
open tabs keep their own sessions. The picker marks this tab as **current**
and the choice for new launches as **active**. Use `/status` to check this tab.

Switching keeps the working directory and starts a fresh shell and conversation.
Theseus cancels the current request and tools, clears queued questions and
results, and shuts down the old shell and MCP servers. If background services
are running, review their PIDs and commands before confirming. Cancelling
leaves them running. Use `/resume` to reopen a saved conversation in the
selected workspace. Selecting the current workspace again only updates the
preference for future launches.

```sh
theseus --list-workspaces
theseus --create-workspace personal
theseus --create-workspace work --clone default
theseus -w work
theseus --workspace work --config ./ci.jsonc -p 'Review the diff'
theseus -w work --list-sessions
theseus -w work --export-trajectory latest > work.json
theseus --rename-workspace personal home
theseus --delete-workspace home
```

`-w` or `--workspace` selects an existing workspace for one invocation. Put
it before the command. Creating a workspace leaves the active choice intact.
If the saved choice is invalid, start with `theseus -w default` and select
`/workspace default` to repair it.

- **Start with a clean config** uses the built-in template.
- **Clone an existing config** copies the entire saved `config.jsonc` from
  any workspace, **including API keys and OAuth tokens**. Subsequent edits
  are independent. A provider that rotates refresh tokens may require a new
  sign-in in the other copy. History, logs, caches, Skills and completion
  files stay with the source.
- Names start with a letter or digit and may also contain `.`, `-` and `_`
  (64 bytes maximum). Rename and deletion require an inactive workspace
  with no live sessions, including runs using its config via `--config`.
  `default` is permanent. Deletion removes the entire workspace directory.
  The CLI requires typing its name in a terminal.

### Files and environment

`default` keeps the existing `~/.theseus/` layout. Named workspaces live
under `~/.theseus/workspaces/NAME/`. Each has its own `config.jsonc`,
`logs/`, `persist/` and `tmp/`. A workspace groups settings and data.
Commands still have access to the same projects and user account.

In `skills.global_dirs` and `shell_settings.completion.spec_dirs`, a leading
`$WORKSPACE` resolves to this root. On first use Theseus migrates the old
standard paths `~/.theseus/skills` and `~/.theseus/completions` to this form.
Use an absolute path to share a directory. `~` still means your home directory.

```json
{
  "workspace_settings": {
    "env": {
      "APP_ENV": "development",
      "AWS_PROFILE": "work"
    }
  }
}
```

Theseus overlays these literal strings on its inherited environment when
starting the shell, agent commands and local MCP servers. Server-specific
`env` entries take priority. Reopen the workspace after editing this section.
The default is `{}`. Names must be nonempty and cannot contain `=`.
Names and values cannot contain NUL. Theseus reserves `HOME`, `PWD`,
`OLDPWD` and `THESEUS_ACTIVE`.

## Choose a config file

Theseus uses the current workspace’s `config.jsonc`. The examples below show
individual sections of that file. Keep your other settings when editing it.
See [MCP servers](MCP.md) to connect external tools.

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
`/reset` reloads it. Logs and history stay in the selected workspace.
Switching to another workspace opens that workspace’s own config.

Theseus creates the default file on first use. If you explicitly select a
missing or invalid file, it exits with code 2 and reports the error on stderr.
It never falls back to the default config. Keep files with credentials out of Git.

## Logs and saved conversations

Theseus stores diagnostics and conversations for `/resume` in
`logs/logs.sqlite3` under the workspace root. Tabs in the same workspace
share this database. Command history and model caches use `persist/persist.sqlite3`
in the same workspace.

```json
"logging_settings": {
  "enabled": true,
  "max_events_size_mb": 100,
  "max_events_age_days": 14,
  "max_trajectories_size_mb": 500,
  "max_trajectories": 100
}
```

Each new logging session runs background cleanup using its config. Only
closed sessions count toward the limits. The oldest events expire by age
or size. The oldest conversations expire as whole units by count or total
size. The size limits measure JSON payloads in MiB. Active tabs, SQLite
overhead and temporary files can take additional space.

Set `enabled` to `false` to stop recording and cleanup for that invocation.
Existing conversations remain available. A zero size or count keeps no
closed records of that kind. Theseus saves a conversation after the first
user question. The old `agent_settings.max_resume_traj` moves to
`logging_settings.max_trajectories` unless the new value is already set.

`/resume` lists conversations whose last request was made in the current
directory first, followed by all others, including those without a saved path.
Both groups show the most recently updated conversations first. Search covers
the entire list. Resuming a conversation keeps your current directory.

**Before upgrading**, copy any old JSONL logs or JSON trajectories you want
to keep outside the logs directory. Theseus removes its timestamped files
without importing them once it detects no other running Theseus process.
SQLite manages `-wal` and `-shm` alongside the database. Leave these files
in place while using Theseus.

### List and export sessions

```sh
theseus --list-sessions
theseus --list-sessions --with-trajectory --limit 10
theseus --list-sessions --json
```

Sessions are listed newest first by start time (UTC). The table shows the
session ID, message and log counts, and a preview of the first question.
`--with-trajectory` excludes sessions without saved messages before applying
`--limit`. Message counts include reminders and model configuration records.
`--json` returns an array with full IDs, `started`, `updated`, `messages`,
`logs` and `first_question` (up to 512 characters).

Use an ID from the table, a unique UUID prefix or `latest`. The table shows
eight characters unless that prefix matches multiple sessions, in which case
it shows the full UUID. Prefixes are checked against all sessions, including
those hidden by filters. `latest` always selects the most recently updated
saved trajectory, even for log exports. Use an explicit ID for shell-only
sessions or to select the same session across multiple commands.

```sh
theseus --export-trajectory latest > trajectory.json
theseus --export-logs a8f31c02 > events.json
theseus --export-session a8f31c02 > session.json
theseus --export-logs > sessions.json
```

Each single-session export writes a JSON object with `id`, `started` and
`timestamp` (last trajectory update). It includes `messages` for a trajectory,
`events` for logs, or both for a full session. **Without an ID, `--export-logs`
exports an array of all sessions with both fields.** Review exports before
sharing them. They can contain commands, prompts, tool output and images.

These commands read the shared database without starting a session or loading
a config. Each export takes a consistent snapshot, including for active
sessions. Missing or ambiguous IDs and requests for a missing trajectory
return exit code 2 with a diagnostic on stderr.

## Shell context

In an interactive session, each foreground `bash` call runs in a fresh subshell of
your current shell. It inherits the working directory, variables, functions,
aliases and active virtual environment. Standard input comes from `/dev/null`.
The agent can change files, but its `cd`, `export` and `exit` affect only that
call. Run dependent commands in one call, or activate the environment yourself
to make it available to every call. With `-p`, each call starts a separate shell.

Before each user prompt, including `-p`, Theseus adds a `<reminder>` with the
current working directory. If you ran a shell command, the same reminder
includes the last command, its exit code when available, and up to 32 KiB
from the beginning and end of its output. It also includes the execution ID
when [shell_history](#agent-access-to-shell-history) can retrieve that command.
After `cd`, the path points to the new directory. This works even with Skills disabled.
The reminder stays with that turn in the saved session. `/resume` restores it
and `/compact` omits it from the summary and recent questions.

Older sessions still load. Earlier versions of Theseus may be unable to
resume sessions that contain working directory or shell command reminders.

## Automatic context compaction

`agent_settings.auto_compact` defaults to `true`, including in older configs.
When the last reported prompt token count reaches `max_context_tokens`
(default `200000`), Theseus summarizes the conversation before the next model
request. This uses an extra model request with the same prompt as `/compact`.
Completed tool results go into the summary. New questions stay verbatim.

If the provider rejects a request for exceeding its context window before
streaming an answer, Theseus can compact existing history and retry once.
Cancelling or failing the summary leaves the previous context intact.

Set `"auto_compact": false` in `agent_settings` to stop at the configured
limit and run `/compact` manually.

## Follow-up questions

Type a question and press Enter while the agent is working. Use Ctrl+G to
switch the draft to Agent or use `/ask`. Shell commands stay in the editor
until the agent finishes and you submit them. Pasting alone never sends a
question.

Use `/status`, `/help`, `/mcp`, `/history` or **Ctrl+R** during a model
request or tool call without interrupting it. These commands stay out of the
conversation. `/status` includes usage from completed model calls. `/mcp`
shows the last discovery results. Run it again when idle to refresh them.
`/ps` and `/stop` remain available for background jobs.

Follow-up questions depend on what the agent is doing.

- During a model response, Theseus closes the request, keeps the text
  received so far and discards any uncommitted tool calls. Pending questions
  go into the next request as separate messages in submission order. Only
  one model request runs at a time.
- During tool execution, started tools keep running. Theseus skips calls
  that have yet to start in a later group. The agent can answer immediately
  or use `wait(job_id)`. Another question interrupts that wait. While a
  foreground group is outstanding, `wait` is the only available tool.
- Each foreground result reaches the conversation once, through a direct
  reply, a wait or a completion reminder. Ctrl+C cancels the current
  operation and its foreground jobs. `/resume` restores saved results.
  It cannot reattach to processes from a saved conversation.

The queue holds up to 32 pending questions or 1 MiB in total. If the queue
is full, the draft stays editable. Each batch of new questions starts a
fresh `max_turns` budget. Existing configurations need no changes.

## Parallel tool calls

Theseus waits for the model's complete response before starting tools. It runs
up to four adjacent calls at a time in either of these groups.

- Read-only tools (`read_file`, `shell_history`, `web_search`, `web_extract`) can
  run together automatically.
- Adjacent `bash` calls can run together when the model passes
  `"independent": true` on **each** call. This optional tool argument defaults
  to `false`. Commands share the filesystem, so a mistaken independence
  declaration can still cause conflicting changes.

Other calls, including `write_file`, `edit_file` and MCP tools, run one at a
time. Theseus waits for a group to finish before starting the next one.
An explicit `parallel_tool_calls: false` in the active provider's request body
also disables local parallel execution.

Each shell command has its own output limit, log and exit status. Results go
back to the model in request order. Ctrl+C cancels the group and skips pending
calls. Changes already made to files persist.

## Background services

Ask the agent to start a service in the background, for example
`Start the dev server in the background and check its health endpoint.`
The agent can use these arguments for the `bash` tool.

```json
{
  "command": "python3 -u -m http.server 8000 --bind 127.0.0.1",
  "background": true,
  "wait_seconds": 2
}
```

By default `background` is false. A background call returns the PID, job ID,
status, log path and initial stdout and stderr after `wait_seconds` (0–30,
default 2) or sooner if the command exits or you send a question. The agent
can use `wait(job_id)` to get the exit status and a bounded tail of the log.
A background exit never starts a model request on its own.
A running PID does not guarantee readiness.
Check the port or health endpoint separately. The agent can use `read_file`
or `tail` on the log. Later output stays out of the terminal.

| Command | Effect in this Theseus instance |
| --- | --- |
| `/ps` | Show only running jobs with their PID, elapsed time, command and log path. |
| `/stop 12345` | Request shutdown of the job with PID 12345. |
| `/stop` | Request shutdown of all background jobs. |

These commands also work while the agent is busy. Ctrl+C during the initial
wait stops that launch. After the tool returns, the job survives cancellation
of later work. On shutdown Theseus sends SIGTERM to the process group and
forces termination with SIGKILL if needed after 500 ms. Normal exit stops
remaining jobs, including at the end of a `-p` invocation.

Use the service's foreground mode without `&` or daemonization. Background
jobs run in a separate shell with the current directory, exported variables
and closed input. Shell-local functions, aliases and unexported variables
are unavailable. Background launches are scheduled individually even with
`independent: true`. A program that leaves its process group can escape cleanup.

Each job has a private temporary directory. The combined log rotates at
1 MiB and keeps one previous file (`output.log.1`). Theseus keeps up to eight
jobs per instance, at most 16 MiB of log data. A new job replaces the oldest
completed entry and its files. If all eight are running, stop one first.
Normal exit removes the temporary files. Completed commands follow the
usual [shell history limits](#agent-access-to-shell-history).

## Tool output

New configs show the first five lines of each agent command or diff. To change
the limit, edit `shell_settings.tool_output_lines` in the current config.

```jsonc
{
  "shell_settings": {
    "tool_output_lines": 5
  }
}
```

- `null` removes the line limit. Older configs without this field get `null` on upgrade.
- `0` hides the output. The command or tool name and file path stay visible.
- A positive integer shows that many lines, followed by `…` only if more output arrives.

The limit covers `bash` stdout and stderr together, or the diff for `edit_file`.
Line wrapping in the terminal does not count as a new line. The interactive
spinner stays visible while the agent works. The same line limit applies to
`theseus -p`. The existing 256 KiB cap on bash previews still applies.

This setting only affects display. Commands you run yourself, the result sent
to the model, log files and [shell history](#agent-access-to-shell-history)
keep their own settings.

## Themes

Run `/themes` and use ↑ and ↓ or type part of a name to preview each
option. The sample shows a question, reasoning, a tool call, its output
and a reply. It never executes the command.

1. **Terminal** — Enter saves the terminal colors, cursor, UI accents and
   syntax highlighting together with matching message backgrounds. **System**
   restores terminal defaults and pairs them with **Classic** backgrounds.
   Choose **Current** to skip straight to backgrounds without changing anything.
2. **Message backgrounds** — the saved palette is selected. Press Enter to
   keep it or preview and apply another one. **Off** hides fills without
   deleting their colors. **Classic** keeps questions on the terminal canvas
   and uses the original light fills for tools and replies.

Esc or Ctrl+C cancels only the current step. For example, select **Ink**,
press Enter, then preview **Ocean**. Enter keeps the Ink terminal with
Ocean message backgrounds. Esc keeps Ink for both.

Previewing a theme also updates visible Theseus prompts, slash
commands and help accents. When the terminal applies a new foreground or
background, Theseus redraws the visible screen without waiting for another
key. Terminals that support synchronized output can display the new colors
and text together. Colors printed by external programs and lines
already in terminal scrollback keep their original styling.

| Light themes | Dark themes |
| --- | --- |
| Light · white | Dark · graphite |
| Paper · warm ivory | Ocean · deep blue |
| Mist · cool gray | Ember · warm charcoal |
| Porcelain · soft lilac | Ink · high contrast |
| Sage · pale eucalyptus | Forest · deep pine |
| Blossom · rose quartz | Nebula · midnight violet |
| Glacier · ice blue | Espresso · roasted coffee |

Theseus saves concrete colors and [palette references](#color-palette) in
the active workspace config or the file selected with `--config`. You can
edit any of them afterwards. For example, to keep Dark and change only its
background, replace `shell_settings.background` with `"#18202A"`. Theseus
reads that value on the next launch and shows **Current — Custom**.
No theme name is required.

A terminal preset updates shared palette entries, which also affects
other references to those entries. The second step changes only
`shell_settings.message_backgrounds` and `shell_settings.message_palette`.
Choosing a preset enables fills. Theseus asks before replacing custom colors
or applying a preview over colors changed by another session. It keeps
comments, unrelated palette names, syntax attributes and disabled highlights.

New and upgraded configs start with the following fields in `shell_settings`.
Migration adds only missing fields and leaves existing colors intact.

```jsonc
{
  "background": null,
  "foreground": null,
  "cursor": null,
  "ui_colors": {}
}
```

Each terminal color accepts `null` to keep the original color, a fixed
`#RRGGBB` or a reference such as `#palette:canvas` that resolves to RGB.
You can set just the background. Once the terminal accepts the theme colors,
Theseus explicitly applies `foreground` to all uncolored text, including bold
labels and headings. Syntax highlighting and other explicit text colors take
precedence. With `foreground` set to `null`, the terminal chooses the default
text color.

The optional `ui_colors` fields `user`, `directory`, `success`, `error`, `muted`
and `inline_code` accept the same formats. Omitted UI colors use the standard
styles.

Theseus queries the terminal before changing its text, background or cursor
(OSC 10, 11 and 12). If a terminal or multiplexer does not reply, the picker
warns that support is limited. When both text and background are requested,
Theseus needs both replies to change either one. You can still save the
preset. The terminal keeps its own ANSI palette for external programs.
A nonempty `NO_COLOR`, `TERM=dumb`, redirected input or output, and one-shot
commands such as `theseus -p` disable terminal color changes.

On normal exit Theseus restores the colors it read at startup or before
the first preview. After a forced termination such as `kill -9`, open a
fresh tab or run the following in a terminal that supports OSC resets.
This resets the three colors to emulator defaults, which may differ from
a parent shell’s custom colors.

```sh
printf '\033]110\007\033]111\007\033]112\007'
```

## Color palette

Define colors in the top-level `palette` object. Use `#palette:name` in
`shell_settings.shell_highlight` and `shell_settings.message_palette` to share
one color across several settings. This example shows a subset of the defaults
and a custom `accent` color.

```jsonc
{
  "palette": {
    "accent": "#C678DD",
    "bright-black": "#464646",
    "pale-orange": "#FFF0DF",
    "pale-blue": "#EAF3FF",
    "pale-green": "#EAF8EE"
  },
  "shell_settings": {
    "shell_highlight": {
      "keyword": ["bold", "#palette:accent"],
      "comment": "#palette:bright-black",
      "string": "green",
      "error": "#E06C75",
      "command": null
    },
    "message_backgrounds": true,
    "message_palette": {
      "user": null,
      "tool_call": "#palette:pale-orange",
      "tool_output": "#palette:pale-blue",
      "llm_content": "#palette:pale-green",
      "llm_reasoning": "#palette:pale-green"
    }
  }
}
```

- Use an ANSI name such as `bright-black` to follow the terminal theme, or
  `#RRGGBB` for a fixed color on truecolor terminals. Both work directly in
  either section as well as in `palette`.
- Palette keys are case-sensitive. References resolve at startup. Unknown
  references and references inside `palette` are invalid.
- Use `null` to turn off an individual highlight or background. Shell highlights
  also accept styles such as `dim` or a list combining styles and a color.

On first load of an older config without `palette`, Theseus adds the default
palette and replaces matching color values in both sections with references.
It keeps unmatched colors, styles, comments and `null` values.

All 20 default colors use fixed RGB values so the same palette works across
truecolor terminals. The 16 ANSI shades match Ghostty’s Apple System Colors
Light theme. Migration leaves an existing `palette` object unchanged.

## Message backgrounds

Interactive sessions can color the full width of submitted questions,
tool calls, tool output, reasoning and replies. `message_palette.user`
applies to questions sent to the agent, including follow-ups. It defaults
to `null` in new and existing configs until you choose a colored preset.
Drafts and commands you run yourself keep the terminal background.

When mixing light and dark presets, Theseus picks a contrasting text color
if its RGB text would be hard to read on the fill. External programs keep
their explicit ANSI colors.

Set `message_backgrounds` to `false` to disable message fills without losing your
palette. A nonempty `NO_COLOR` or `TERM=dumb` also disables them. These
backgrounds do not affect `theseus -p`.

## Shell prompt

The prompt shows your username, the workspace name (except `default`) and
the current directory. Set `show_workspace` to `false` to hide the name. To add
more information, enable individual fields in `shell_settings.prompt`. Older
configs use these defaults for missing fields.

```jsonc
{
  "shell_settings": {
    "prompt": {
      "show_route": true,
      "show_workspace": true,
      "git_branch": false,
      "git_dirty": false,
      "exit_code": false,
      "duration": false,
      "duration_threshold_ms": 3000
    }
  }
}
```

With Git, exit status and duration enabled, a failed build might leave this prompt.

```text
euclid theseus-shell git:(master*) [✗ 101] [12s]>
```

- `git_branch` shows the current branch or `HEAD` when detached.
- `git_dirty` adds `*` for staged, unstaged or untracked files. With the branch
  hidden, a dirty repository shows `git:(*)`.
- `exit_code` shows only nonzero exit codes from the last user shell command.
- `duration` shows the time taken by that command at or above
  `duration_threshold_ms`. Set the threshold to `0` to show every duration.
  Times under one second use milliseconds. Longer times use whole seconds.

Git runs in the background only when a Git field is enabled. Theseus checks
at startup, after shell commands and agent requests, and on `/reset`. Outside
a repository, or if Git is missing or takes more than one second, the Git
section disappears. Agent command previews use the prompt from the start of
the request. Agent tools and slash commands leave the last shell result intact.

## Terminal integration

In an interactive session Theseus reports the working directory via OSC 7.
It also sends OSC 133 markers for the prompt, input, output and exit status.
Terminals that support these markers can offer command navigation and output
selection. A request to the agent counts as one command, including all its
tool calls. Its status is `0` on success, `1` on failure and `130` on cancellation.

In Ghostty on macOS, hold Command and triple-click a line of output to select
the command's entire output. Theseus restores prompt and input markers when
it repaints the screen so the selection excludes the command itself.

Theseus skips OSC 133 for `TERM=dumb`, redirected output and one-shot commands.
`NO_COLOR` and `shell_settings.prompt.show_route` only affect appearance.

## Shell or agent

At the main prompt, a green `>` means Enter runs the command in the shell.
A cyan `>` sends the text to the agent. Empty input and local commands such
as `/help` keep the neutral prompt. With a nonempty `NO_COLOR` or `TERM=dumb`,
the prompt shows `[shell]` or `[agent]` in place of the color cue.

Set `shell_settings.prompt.show_route` to `false` to hide automatic colors
and labels. Routing stays the same, and **Ctrl+G** still shows your manual
choice. On startup, Theseus writes `"show_route": true` to older configs
that lack this field.

Press **Ctrl+G** on a draft to switch its destination without changing the
text. The label stays visible as you edit. Press **Ctrl+G** again to restore
automatic routing. Clearing, submitting or cancelling the draft resets the
choice. History recalls a manual choice with an explicit `/shell` or `/ask`
prefix so repeating the command keeps its destination.

Explicit `/ask`, `/shell`, local commands and multiline editors ignore
**Ctrl+G**. Only accepted text affects the destination. Gray suggestions
are excluded.

## Editing commands

These shortcuts work at the main prompt and in multiline `/ask` and `/shell`.

| Shortcut | Action |
| --- | --- |
| `Ctrl+A` / `Ctrl+E` | Move to the start or end of the current line |
| `Ctrl+W` | Cut the previous word or path component |
| `Ctrl+U` / `Ctrl+K` | Cut from the cursor to the start or end of the line |
| `Ctrl+Y` | Insert the last cut from this draft |
| `Ctrl+_` | Undo an edit and restore the cursor |
| `Alt+.` | Insert the last argument from shell history at the cursor |
| `Ctrl+X` then `Ctrl+E` | Open the draft in an external editor |

After `ls 'My Documents'`, type `cd ` and press **Alt+.** to get
`cd 'My Documents'`. Press it again to replace the argument with an earlier
one. **Ctrl+_** undoes the whole sequence. Theseus checks up to 1,000 submitted
shell commands, starting with this tab, then other sessions. It skips drafts,
commands without arguments and here-documents. Quotes and escapes are preserved.
Substitutions such as `$(pwd)` remain text until you run the command.

A run of typing, a paste, a Tab completion or each accepted inline suggestion
takes one undo step. Quoted and escaped spaces stay inside a word. Cut text
and undo steps are local to the draft. API key fields keep neither.

### External editor

Set `export EDITOR=vim` in the current shell, then press **Ctrl+X** followed
by **Ctrl+E**. Theseus uses `$EDITOR`, then `$VISUAL`, then `vi`. You can include
quoted arguments. For a graphical editor, use a command that waits for the
file to close, such as `export EDITOR="code --wait"`.

Save and quit to return to the same input mode. Review the draft and submit
it separately. **Ctrl+_** undoes the entire edit. If the editor fails or the
file is unchanged, the original text and cursor stay in place. The shortcut
is available while editing an idle prompt, outside API key fields and history
previews.

## Command history and inline suggestions

In the main prompt, type the beginning of a command to see a gray suggestion.
Theseus matches only single-line shell commands you ran in the current directory.
It favors commands you run more often there and breaks ties by recency.
After `cd`, the suggestions follow the new directory. If nothing matches there,
the prompt shows only what you typed.

- **→** accepts the entire suffix. **Alt+→** accepts the next word.
- **Esc** hides the suggestion until you edit the line. **Tab** uses completion.
- **Enter** submits only the text you have typed or accepted.

Set `shell_settings.autosuggestions` to `false` to disable suggestions independently
of Tab. Existing configs default to `true`.

### Browse history

Open `/history` to see each run separately, including its exit status, duration
and local start time when available. Use `/history cargo test` to filter by input.
**Ctrl+R** starts with your current draft and groups repeated inputs by their
most recent run. In multiline `/ask` or `/shell`, only entries of that kind appear.

| Key | Action |
| --- | --- |
| **↑** / **↓** | Move the selection. **Ctrl+R** advances to the next match. |
| **Enter** | Insert your input for editing. Multiline entries reopen in their original mode. Submit separately to run. |
| **Ctrl+O** | Preview saved output. Scroll with arrows, Page Up/Down or Home/End. **Esc** returns to the results. |
| **Ctrl+F** | Switch between input search and a case-insensitive substring search in saved output. Each matching run appears separately. |
| **Ctrl+L** | Toggle between all directories and the current directory. A command belongs to the directory it started in. |
| **Ctrl+A** | Show or hide agent `[bash]` calls. **Enter** on a call opens its output. |
| **Ctrl+U** | Clear the query. |
| **Delete** or **Ctrl+D** | Press **y** to delete the selected entry and its output. Any other key cancels. |
| **Esc** or **Ctrl+C** | Close the list and restore the draft and cursor. |

For example, type `/history E0308`, press **Ctrl+F**, then **Ctrl+O** to jump
to the first matching line in the selected run. Search covers only the
[retained output](#history-limits).

Tabs in a workspace share `persist/persist.sqlite3`. Deletion affects those tabs and
the read-only `shell_history` tool. It leaves session logs and messages intact.
Running commands and live drafts are protected.

At the prompt, **↑** starts a fresh snapshot of the latest 1,000 distinct user
inputs across directories. **↓** past the newest entry restores your draft and
cursor. Inline suggestions use the latest 1,000 distinct single-line commands
in the current directory. Arrow keys, **Alt+.** and inline suggestions exclude
agent `bash` calls.

Close tabs running an older version before upgrading. On the first shell
launch, Theseus moves `history.sqlite3` and the OpenRouter, Z.ai and Fireworks
model caches into `persist.sqlite3`. It imports `history_command_v2.json` only
if the old database has not already imported it. Theseus removes the old files
after successful migration and keeps no backups. Failed imports can be retried
on the next launch.

### History limits

Theseus adds this section to older configs on first use. Omitted fields
in an existing section use the defaults below.

```json
"history_settings": {
  "max_entries": 10000,
  "max_shared_entries": 1000,
  "max_output_size_kb": 64,
  "max_total_output_size_mb": 50
}
```

| Setting | What it limits |
| --- | --- |
| `max_entries` | Saved user input, including prompts and slash commands. Active drafts and running commands are protected until they finish. |
| `max_shared_entries` | Completed user commands and agent `bash` calls available to `shell_history` across all directories. Expired agent calls are deleted. User input stays subject to `max_entries`. |
| `max_output_size_kb` | KiB per command. Long output keeps its beginning and end. |
| `max_total_output_size_mb` | MiB of saved UTF-8 output across both sources. The oldest outputs are cleared first, keeping command text and status. |

Use nonnegative integers. Setting either size to zero clears saved output.
Setting a count to zero removes completed entries from that history.
The user and agent share a single row for each user command, so removing
user input also removes its output and access through `shell_history`.

All tabs and `--config` files share the database. Each applies its own
limits when opening history and saving entries. Use `/reset` to reload
changed limits. Lower limits can permanently trim data saved by other tabs.

SQLite enables `auto_vacuum=FULL` to release free pages on commit. The first
launch with an older database can take longer and use temporary disk space
while SQLite rebuilds the file. The output budget excludes user input,
metadata, directory visits, model caches and SQLite overhead.

### Agent access to shell history

The read-only `shell_history` tool can inspect completed user shell commands
and agent `bash` calls across sessions, including `-p`. It only sees commands
started in the current directory. A `cd` belongs to the directory it left.
Drafts, agent prompts and slash commands such as `/config` are excluded.

| Example tool arguments | Result |
| --- | --- |
| `{"action":"list","failed_only":true}` | Recent failures with IDs, commands, source, timing and status |
| `{"action":"search","query":"cargo test","limit":5}` | Up to five matching commands, newest first |
| `{"action":"search","pattern":"E0308"}` | Commands whose saved output contains `E0308` |
| `{"action":"search","query":"cargo build","pattern":"E0308","failed_only":true}` | Failed builds that printed `E0308` |
| `{"action":"read","id":42,"pattern":"error","tail":10}` | Last ten matching lines of saved output |

Search requires `query` (command text), `pattern` (saved output), or both.
When supplied together, both must match the same execution. With `pattern`,
each result includes the first matching line number and a short excerpt.
Use `read` with the returned ID and the same pattern to see more matches.
Line numbers refer to the saved text. Missing or discarded output cannot match.

List and search default to 20 commands. Use `session_id` from a result to
restrict either to one shell session. Shell session IDs are separate from
the agent sessions in `--list-sessions`. Read defaults to 200 lines. Use
`offset` and `limit` for paging, or `head` or `tail` for one end of the output.
Counts are limited to 200. Filters use case-insensitive literal text.

The `history` table in `persist.sqlite3` stores plain text under the
[history limits](#history-limits). Alternate-screen output is excluded.

**Commands and output can contain secrets.** Tool results go to your model
provider. New configs enable the tool. On upgrade, Theseus adds it to the
previous default set of `read_file`, `write_file`, `edit_file` and `bash`.
Theseus leaves custom tool lists unchanged. It never shares older commands
retroactively through this tool.

- Set `shell_settings.save_command_output` to `false` to save only metadata
  and command text for new executions. Previously saved output remains readable.
- To disable the tool and stop sharing new commands, remove `shell_history`
  from `agent_settings.build_in_tools` and leave `save_command_output` in the
  config so the upgrade won't add the tool back.

These settings do not change the last-command reminder, direct `bash` results
or session logging.

## Tab completion

Press **Tab** to insert a unique match. For multiple matches, Theseus inserts
the common prefix and opens a menu. Type to narrow the list. When only one
match remains, **Tab** or **Shift+Tab** inserts it and closes the menu.
With several matches, use **Tab** or **↓** to move forward and **Shift+Tab**
or **↑** to move back. **Enter** accepts
the highlighted item. Press **Enter** again to run the command. **Esc** restores
the original word and cursor.

Try `git che`, `git checkout feat`, `cargo bu`, `cd /us` or `/sta` followed by
**Tab**. Command lookup follows the shell’s current `PATH`. Bash and Zsh also
supply alias and function names. In `/ask`, Tab only completes paths.

For `cd`, **Tab** matches the start of a folder name against both local and
previously visited directories. Local matches appear first. A folder found
in both lists appears once, using its local path. For example, `cd thes`
can complete to `cd ~/Projects/theseus-shell/` even inside that project.
Keep typing to filter the menu by folder name. An empty argument, `cd -`
and paths containing `/` keep their usual completion behavior.

Tabs share the last roughly 10,000 visits in `persist.sqlite3`. Each interactive
tab records its starting folder and subsequent directory changes. Repeating
`cd` to the same folder counts as a single visit. Theseus skips missing
directories and ranks paths by visit count, breaking ties by most recent
visit. On upgrade, Theseus initializes the list once from the working
directories in command history.
To use local folders only, put
`{"name":"cd","args":{"template":"folders"}}` in `~/.theseus/completions/cd.json`.

For subcommands, flags and named arguments, Tab prefers a prefix match.
If none match, type at least two characters in order, such as `make rdbg`
for `release-debug`. Paths, PIDs and variables use prefix matching only.

| Example before Tab | Suggestions | JSON source |
| --- | --- | --- |
| `cd thes` | Previously visited directories alongside local folders | `history.directories` |
| `npm run ` | Script names in the current `package.json` | `npm.scripts` |
| `make ` | Literal targets in GNUmakefile, makefile or Makefile | `make.targets` |
| `ssh user@` | Literal Host aliases in `~/.ssh/config` | `ssh.hosts` |
| `kill -9 ` | PIDs with process names from `ps` | `process.ids` |
| `echo $HO` or `echo ${HO` | Exported names in the current shell, without values | Built into the editor |
| `docker compose logs ` | Service names in the local Compose YAML | `compose.services` |
| `docker logs `, `docker run ` | Containers and images | `docker.containers`, `docker.images` |
| `kubectl -n `, `kubectl get pods `, `kubectl get deploy ` | Namespaces, pods and deployments | `kubectl.namespaces`, `kubectl.pods`, `kubectl.deployments` |

Theseus reads local files up to 1 MiB without running project scripts or
following include directives. It supports `make -C`, `make -f` and
`docker compose -f`. Compose service names work without a Docker daemon.

Set `docker` or `kubectl` to `true` to allow Tab to query the corresponding
CLI. Both default to `false` because the CLI may contact a remote service.
These lookups use the environment Theseus started with. Kubernetes lookups
honor a literal `-n` or `--namespace`. Results are cached for two seconds.
Editing cancels a running lookup. The time limit is 1.2 seconds for Docker
and Kubernetes and 400 ms for Git and process names.

These defaults also apply to older configs and files selected with `--config`.

```jsonc
{
  "shell_settings": {
    "autosuggestions": true,
    "completion": {
      "enabled": true,
      "builtin_specs": true,
      "docker": false,
      "kubectl": false,
      "spec_dirs": ["$WORKSPACE/completions"],
      "max_visible_items": 8
    }
  }
}
```

Set `enabled` to `false` to disable completion or `builtin_specs` to `false` to
skip [embedded descriptions](../completions/). The directories in `spec_dirs`
are searched in order. Use absolute paths or paths starting with `~/` or `$WORKSPACE/`.
The first matching JSON file replaces the entire embedded description.
Changes are picked up on the next lookup. Invalid files produce a diagnostic
and Theseus falls back to the embedded description or ordinary path completion.

For example, in `default` save this as `~/.theseus/completions/deploy.json` and try
`deploy --env st` followed by **Tab**.

```json
{
  "name": "deploy",
  "options": [
    {
      "name": ["-e", "--env"],
      "description": "Deployment environment",
      "args": { "suggestions": ["staging", "production"] }
    }
  ],
  "args": { "template": "folders" }
}
```

The filename must match the command. Use `subcommands` for nested commands and
`options` for flags. Each can have a `name`, a `description` and `args`.
An argument can offer string `suggestions`, a `template` (`folders` or
`filepaths`), or a `source` from the table above or the [Git example](../completions/git.json).
For positional arguments, use an array and set `isVariadic` on the last entry
to repeat it. Theseus reads JSON data only. Fig TypeScript modules, scripts
and custom JavaScript generators are unsupported.

## Agent Skills

By default, the model receives skill names, descriptions and absolute paths
from the project and your home directory. For untrusted checkouts, you can
keep only personal skills with this setting.

```jsonc
{
  "skills": { "project_dirs": [] }
}
```

Set `skills.enabled` to `false` to disable Skills entirely. See
[Agent Skills](SKILLS.md#configuration) for search paths and a `SKILL.md` example.

## OpenRouter

OpenRouter is the default provider. Choose **Model providers → OpenRouter**
and enter your API key, then select a model. If a key is already saved,
choose **Use saved API key**, **Update API key** or **Remove API key**.

## Use a ChatGPT plan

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

## Use a Z.ai GLM Coding Plan

1. Get a [Z.ai API key](https://z.ai/manage-apikey/apikey-list) for your GLM Coding Plan.
2. Choose **Model providers → Z.ai** in `/config`. Paste the key and press **Enter**.
   Theseus masks the input and saves the key in plain text in the selected config.
   If a key is already saved, choose **Use saved API key** or **Update API key**.
3. Select a model from the Coding Plan catalog.

Theseus uses the [Coding Plan Chat Completions endpoint](https://docs.z.ai/devpack/tool/others)
for interactive and `-p` requests. It never follows redirects or switches to the
general API when a request fails. Existing configs without `zai` keep working.
Saving a Z.ai key adds the section without changing other providers.

## Fireworks AI

1. Create a [Fireworks API key](https://app.fireworks.ai/api-keys).
2. In `/config`, choose **Model providers → Fireworks AI** and paste the key.
   Theseus masks it on screen and stores it in the selected config file.
3. Select a model to activate Fireworks for both interactive and `-p` requests.
   Use **Select model** to change it later. Check the active model with `/status`.

The picker skips models that Fireworks marks as incompatible with chat or
tool calls. You can also enter a custom deployment ID.
For a [Fire Pass key](https://docs.fireworks.ai/firepass) (`fpk_…`), use a
router enabled for your pass. If catalog access is restricted, enter the full
`accounts/fireworks/routers/…` ID from the Fire Pass page.

Theseus sends streaming requests directly to the
[Fireworks Chat Completions endpoint](https://docs.fireworks.ai/getting-started/quickstart).
Existing configs work without a `fireworks` section. Saving a key adds it
without changing other providers.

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

Return to **Model providers → LiteLLM** to update the key or change gateways.
A new gateway requires a fresh key entry and starts a new conversation.
Updating only the key and confirming the same model preserves the conversation.
Existing configs can omit `litellm`. The first completed setup adds it and
preserves the other providers’ settings.

## Provider settings and migration

`llm_request_settings.provider` selects `openrouter`, `chatgpt`, `zai`, `fireworks` or `litellm`.
Each has its own endpoint, retry count, connection timeout and stream idle timeout. The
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
      "body": { "model": "", "stream": true },
      "header": { "Authorization": "", "Content-Type": "application/json" }
    },
    "chatgpt": {
      "base_url": "https://api.openai.com/v1/responses",
      "retries": 3,
      "connect_timeout_seconds": 30,
      "stream_idle_timeout_seconds": 60
    },
    "zai": {
      "base_url": "https://api.z.ai/api/coding/paas/v4/chat/completions",
      "models_url": "https://api.z.ai/api/coding/paas/v4/models",
      "api_key": "",
      "model": "",
      "retries": 3,
      "connect_timeout_seconds": 30,
      "stream_idle_timeout_seconds": 60
    },
    "fireworks": {
      "base_url": "https://api.fireworks.ai/inference/v1/chat/completions",
      "models_url": "https://api.fireworks.ai/inference/v1/models",
      "api_key": "",
      "model": "",
      "retries": 3,
      "connect_timeout_seconds": 30,
      "stream_idle_timeout_seconds": 60
    },
    "litellm": {
      "base_url": "",
      "api_key": "",
      "model": "",
      "retries": 3,
      "connect_timeout_seconds": 30,
      "stream_idle_timeout_seconds": 60
    }
  }
}
```

The Z.ai and Fireworks URLs are fixed. Older configs can omit `models_url`.
If no model is set, choose one in `/config` before sending a request.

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
`stream_idle_timeout_seconds` to 60 for all providers. For OpenRouter, edit
`body.stream` under `openrouter`, then restart Theseus or run `/reset`.

With `stream` absent or `false`, requests retain the JSON response path. Streaming
supports one choice (`n` absent or `1`) and passes through explicit `stream_options`.
An endpoint returning JSON to a streaming request is handled without a second request.

In the terminal, reasoning and formatted Markdown appear as they arrive, above the
existing spinner and editor. Tools run after Theseus validates the complete assistant
message at `[DONE]` for OpenRouter, Z.ai, Fireworks AI and LiteLLM or
`response.completed` for ChatGPT.
Cancelled or interrupted streams retain their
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
its block finishes, then printed once without ANSI controls. Visible
[tool output](#tool-output) lines remain live. `/compact` uses streaming internally
without displaying its summary.
Public `Agent::run` and `run_with_context` continue returning the complete String.
`/status` shows unavailable usage as `n/a` and marks incomplete totals as `partial`.
The last known context-token estimate is listed separately and still guards the
context limit when the current request has no usage.

## WebSearch

Open `/config` → **Web search providers → Tavily** and paste a
[Tavily API key](https://app.tavily.com/). The next request can use both
tools with any LLM provider.

Choose **None** to disable search and keep the key (`web_search.disabled: true`).
Choose **Tavily → Use saved API key** to enable search again. To delete the key,
choose **Tavily → Remove API key** and confirm. Existing configurations without
`disabled` enable search when a key is present.

Run `/status` to check the **web search** row. It shows `enabled (Tavily)`
when a key is enabled and `disabled` otherwise. This check runs locally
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
