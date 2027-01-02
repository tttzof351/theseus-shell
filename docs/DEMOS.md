# Recording the README demos

Run from the repository root. Each recording replaces its matching
[`assets/<scenario>.gif`](../assets/) after the scenario and GIF checks pass.

```sh
python3 demos/record.py --help                 # List scenarios
python3 demos/record.py --check                # Check all without writing GIFs
python3 demos/record.py --check fix-this       # Check one
python3 demos/record.py fix-this               # Record one
python3 demos/record.py                        # Record all
```

## Requirements

- [Rust and Cargo](DEV.md#build-and-run), Bash, Git and Python 3.10+ with `venv` and pip.
- [VHS](https://github.com/charmbracelet/vhs) (tested with 0.11.0), ttyd,
  Chrome or Chromium, FFmpeg and Fira Code.
- For key captions in `navigate-and-autocomplete` and `search-output`, install
  Node.js, `rsvg-convert` (librsvg) and Roboto.

Both modes need network access to install pytest for `shell-environment`
and fetch `itoa` for `use-in-scripts`. No model credentials are needed.

## Interactive scenarios

| Scenario | What the recording checks |
| --- | --- |
| [follow-up](../demos/scenarios/follow-up/) | A local Python test waits five seconds before retrying. The agent receives a question while the command is running and a completion notification after it passes. |
| [search-output](../demos/scenarios/search-output/) | The tape reads a sample delivery log, clears the screen, searches saved output for `timeout` and opens the matching run. |
| [workspaces](../demos/scenarios/workspaces/) | Setup clones the temporary default config into `work` and sets different `APP_ENV` values. The same script prints both API URLs without contacting either server. |
| [themes](../demos/scenarios/themes/) | The picker previews Sage and Blossom. The agent then reads a real task list using the new colors. |

## How it works

[`record.py`](../demos/record.py) builds Theseus and gives each run a temporary
home, config and project under `target/demos/`. The demos use a
[light terminal theme](../demos/theme.tape) with the default Theseus message
colors. A [local HTTP server](../demos/mock_server.py)
returns scripted model replies. Theseus runs the actual commands and edits
the project copy. Only run trusted scenarios. The temporary home is not a sandbox.

`--check` runs the same terminal interactions with shorter delays and checks
the screen and model requests. It skips GIF rendering and captions. After
recording, review the GIF for clipping and timing before committing it.

## Add a scenario

Copy [fix-this](../demos/scenarios/fix-this/) to a new directory under
[`demos/scenarios/`](../demos/scenarios/). Its directory name becomes the GIF name.

- Put one sample directory in `project/`. Its name appears in the prompt.
- Optionally add `setup.sh`. Bash runs it with `-eu` in the project copy.
- Start `demo.tape` with `# Crop HEIGHT` in pixels. The recorder adds the output
  and [theme](../demos/theme.tape). Type `./start` to open Theseus in the project,
  `./start home` to start in the temporary home or `./start bash` to demo the CLI.
  Use `Wait+Screen` for checkpoints and `Sleep` for reading time.
- To show keyboard shortcuts, add a [footer.mjs](../demos/scenarios/search-output/footer.mjs)
  that calls [`addCaptions`](../demos/captions.mjs) with the top of the caption
  bar in pixels and the starting frame, key and action for each hint (25 fps).
- For agent interactions, define ordered `steps` in
  [responses.json](../demos/scenarios/fix-this/responses.json). Each step checks
  `expect` strings in user messages or the latest tool result and returns
  `content`, a `tool` with `arguments`, or both. Optional `delay` is in seconds.
  Set [`follow_up`](../demos/scenarios/follow-up/responses.json) to `true`
  for a question during a tool call. The mock checks the running tool receipt
  and matches `expect` against the new question.
  See [use-in-scripts](../demos/scenarios/use-in-scripts/responses.json)
  for the alternate `ci` model. Omit the file for shell-only demos.
