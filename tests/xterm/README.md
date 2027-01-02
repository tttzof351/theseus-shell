# xterm.js terminal checks

For the overall verification workflow, fmt/Clippy requirements and Rust/PTY test
commands, see the [development guide](../../docs/DEV.md#required-checks).

On Linux or macOS, from the repository root, with the project's Rust toolchain,
Node.js 22+, Vim, curl and GNU Wget:

```sh
npm --prefix tests/xterm ci --ignore-scripts --no-audit --no-fund
npm --prefix tests/xterm test
```

The command runs selected PTY tests in `tests/application_pty/`.
The scenarios export their actual output
bytes, resize boundaries and named checkpoints into a fresh `target/xterm/run-*`
directory. Checkpoints use the exact bytes inspected by the Rust wait condition;
completion checks must also wait for native history publication, since a hidden
spinner alone does not mean the background layout has finished. The runner then
feeds those bytes into **@xterm/headless 6.0.0**. Both
dependencies are pinned in `package-lock.json`; no browser or native Node PTY addon
is required. The HTTP provider is a local fixture and uses no API keys or external
LLM service.

The traces cover the following scenarios.

- OSC 133 marker order, status codes and cursor positions during shell and
  agent execution, cancellation, tool calls, resize and Vim handoff
- curl and GNU Wget progress after 10,000 lines, completion and Ctrl+C at 50%
  using a loopback HTTP server
- Ctrl+C during continuous `yes` output, prompt recovery and reuse of the same shell
- follow-up questions during a running command and a subsequent wait, with one copy of each question, answer and command output in scrollback
- local shell commands and Ctrl+C during an agent tool call, plus a streamed
  response and tool call while real Vim owns the alternate screen
- shell and agent prompt colors, Ctrl+G overrides, submission and cancellation
- configured shell prompt, failed commands, Git changes made by the agent,
  cursor position in a narrow window and leaving the repository
- Tab completion, cancellation, menu selection and a personal specification
- cd completion for the current folder, history ranking, filtering and the new prompt after Enter
- npm script filtering, escaped Unicode arguments and fuzzy Make target selection
- Ctrl+X Ctrl+E with real Vim, return to the draft and one-step undo
- Alt+. insertion of a quoted argument in the middle of a command, undo and execution
- command editing, cut and yank, undo of a multiline paste and Unicode cursor placement
- Ctrl+R and `/history` search, output preview, deletion, cursor restoration and insertion
- inline history suggestions, gray suffix styling, cursor position, partial
  acceptance, dismissal and execution of accepted text only
- directory-specific suggestions when switching between two projects with
  the same directory name and returning to the first
- long suggestions at the bottom of a full terminal across 80 → 32 → 80 columns,
  including a wide character at the wrap boundary, no preview in scrollback
  and a single copy of the preceding command's output
- path completion through command execution, including escaped spaces, Cyrillic
  menu filtering and cursor placement after emoji and CJK characters
- two agent subshell calls followed by a user command with the original shell state
- Custom endpoint setup, masked token entry, image input confirmation, cancellation and a local model without a token
- LiteLLM gateway setup, masked credentials, searchable models and switching gateways
- masked MiniMax M Plan key entry, model confirmation and status
- masked Fireworks AI key entry, model selection, status and switching back to Custom
- provider menus, cancelling Z.ai setup and confirming the current Custom model
- masked key entry and switching WebSearch on and off during a conversation
- skill availability before the first prompt submission, selection and cyan
  notices across resize, including repeated reads of one skill
- 180 bash output rows followed by a 36-row streaming table;
- a late Markdown reference, a code fence, Cyrillic, CJK and emoji across resize;
- cancellation, provider failure and truncated SSE, followed by another request;
- shell stdin, wrapped output, real Vim in the alternate screen, resize and return
  to another streaming response.

Every trace is replayed four ways: `scrollOnEraseInDisplay` disabled/enabled, each
with whole and fragmented byte writes. The enabled setting matches VS Code's
erase behavior. Unicode 11 is loaded for both modes, matching VS Code's default
width calculation. The fragmented mode splits ANSI sequences and UTF-8 across
writes; resize events are applied at their recorded byte offsets.

Assertions inspect the terminal's actual buffers and cells: output uniqueness and
order, native scrollback, intermediate previews, spinner/draft leakage, editor
cursor position, bold attributes and alternate-screen isolation. They use semantic
expectations, not screenshots or snapshots computed by `vt100`.

A parser handler records OSC 133 events as xterm.js receives them. The
`osc133-selection` trace checks the text between prompt rows on return from
the PTY, after a second command, after resize and in scrollback. xterm.js
does not exercise Ghostty's native selection logic.

In Ghostty on macOS, run `seq 1 10` and hold Command while triple-clicking
`5`. Only lines 1 through 10 should be selected. Repeat after `echo AFTER`,
after resizing the window and after `seq 101 150` moves the first command
into scrollback.

To check native navigation, run `echo first`, `false` and `seq 1 200` in
Theseus in Ghostty or WezTerm. Use the terminal's previous and next prompt
actions. Check that each command has a single stop, then resize the window
and repeat. Try selecting the output of `echo first` and check that it excludes
the prompt and the next command.

Two additional negative checks restore each original bug in the captured long
output (`ED2` repaint and `CSI S` publication). Both mutated replays must fail the
same assertions. Missing traces/checkpoints, Cargo failures and replay failures
make the command exit unsuccessfully.

Traces are retained for diagnosis. A failed replay also writes a `.failure.json`
with screen/cursor/buffer state and a readable `.history.txt`. Replay an existing
recording without rerunning Cargo:

```sh
npm --prefix tests/xterm test -- --replay /absolute/path/to/target/xterm/run-XXXXXX
```

Ordinary `cargo test` keeps its Rust/vt100 checks and does not require Node. Setting
`THESEUS_XTERM_TRACE_DIR` enables trace export, but exporting alone does not run
xterm.js assertions. CI runs both suites on Linux and macOS and uploads recorded
traces on failure.

This tests xterm.js parsing, cells, screen buffers and reflow. It does not test
browser font/GPU rendering, VS Code shell-integration extensions, terminal replies
fed back into a running application, or other terminal emulators. During capture,
the existing Rust fixture still uses vt100 to wait for application states; xterm.js
independently verifies those recorded states afterwards.

The uniqueness assertions cover scenario output, not every line of the startup
help banner. Inspection of the resize recordings also shows repeated startup
banner rows (for example, `— resume agent session` occurs twice in the Markdown
and Vim traces). Native resize scrolling and managed publication need a separate
investigation for that case; these passing checks do not certify banner uniqueness.

Relevant upstream interfaces: [headless terminal API](https://github.com/xtermjs/xterm.js/blob/master/typings/xterm-headless.d.ts)
and [VS Code terminal setup](https://github.com/microsoft/vscode/blob/main/src/vs/workbench/contrib/terminal/browser/xterm/xtermTerminal.ts).
