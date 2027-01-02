# Theseus demos

## Gallery

The [README](../README.md#usage) shows two demos in both themes. On the website,
choose a scenario from **All demos** to compare the light and dark recordings
side by side. On narrow screens the recordings stack vertically. Click either
recording to enlarge it or use **Replay** to restart both.

| Scenario | Light theme | Dark theme |
| --- | --- | --- |
| Fix a build error | [Light](../assets/fix-this.gif) | [Dark](../assets/fix-this-dark.gif) |
| Ask a question while tests run | [Light](../assets/follow-up.gif) | [Dark](../assets/follow-up-dark.gif) |
| Navigate and autocomplete | [Light](../assets/navigate-and-autocomplete.gif) | [Dark](../assets/navigate-and-autocomplete-dark.gif) |
| Use your existing environment | [Light](../assets/shell-environment.gif) | [Dark](../assets/shell-environment-dark.gif) |
| Ask about command output | [Light](../assets/command-output.gif) | [Dark](../assets/command-output-dark.gif) |
| Find a command by its output | [Light](../assets/search-output.gif) | [Dark](../assets/search-output-dark.gif) |
| Switch workspaces | [Light](../assets/workspaces.gif) | [Dark](../assets/workspaces-dark.gif) |
| Customize terminal colors | [Light](../assets/themes.gif) | [Dark](../assets/themes-dark.gif) |
| Use project skills | [Light](../assets/project-skills.gif) | [Dark](../assets/project-skills-dark.gif) |
| Run Theseus in scripts | [Light](../assets/use-in-scripts.gif) | [Dark](../assets/use-in-scripts-dark.gif) |

## Preview the website

Use Python 3.10+ with pip and venv to build the gallery and documentation.
From the repository root, prepare a virtual environment once and whenever
[the dependencies](../site/requirements.txt) change.

```sh
python3 -m venv target/site-venv
target/site-venv/bin/python -m pip install -r site/requirements.txt
```

Build and serve the site without Rust, VHS or a model account.

```sh
target/site-venv/bin/python site/build.py
python3 -m http.server 8164 --bind 127.0.0.1 --directory target/site
```

Open [the documentation](http://127.0.0.1:8164/docs/),
[the gallery](http://127.0.0.1:8164/#demos) or an individual
[scenario](http://127.0.0.1:8164/#demo/follow-up). Rebuild after changes
and reload the browser. Press Ctrl+C to stop the server.

## Update the documentation

Edit Markdown in `docs/`. For a new article, add its filename, URL slug and
sidebar label to [the navigation](../site/navigation.json). The empty slug
selects the landing page at `docs/`. Use relative Markdown links, including
heading fragments, so the same files work on GitHub. The build generates
the search index and checks local links, gallery targets and anchors.
Keep the generated files in `target/site/` out of version control.

## Publish with GitHub Pages

In **Settings → Pages**, select **GitHub Actions** as the source. Run
[Pages](../.github/workflows/pages.yml) on `master` for the first deployment.
Changes to the site, documentation, recordings or scenario tapes trigger subsequent builds.
Pull requests only check the build. The workflow uploads just `target/site`
when Pages is enabled.

## Record demos

Run from the repository root. The light recording is `<scenario>.gif` and
the dark one is `<scenario>-dark.gif`. Both live in [assets](../assets/).

```sh
python3 demos/record.py --help                 # List scenarios
python3 demos/record.py --check                # Check both themes without writing GIFs
python3 demos/record.py --check fix-this       # Check one pair
python3 demos/record.py fix-this               # Record one pair
python3 demos/record.py --theme dark fix-this  # Record only the dark version
python3 demos/record.py                        # Record all pairs
```

## Requirements

- [Rust and Cargo](DEV.md#build-and-run), Bash, Git and Python 3.10+ with `venv` and pip.
- [VHS](https://github.com/charmbracelet/vhs) (tested with 0.11.0), ttyd,
  Chrome or Chromium, FFmpeg (including `ffprobe`) and Fira Code.
- For key captions in `navigate-and-autocomplete` and `search-output`, install
  Node.js, `rsvg-convert` (librsvg) and Roboto.

Both modes need network access to install pytest for `shell-environment`
and fetch `itoa` for `use-in-scripts`. No model credentials are needed.

## Interactive scenarios

| Scenario | What the recording checks |
| --- | --- |
| [follow-up](../demos/scenarios/follow-up/) | A local Python test waits five seconds before retrying. The agent receives a question while the command is running and a completion notification after it passes. |
| [search-output](../demos/scenarios/search-output/) | The tape reads a sample delivery log, clears the screen, searches saved output for `timeout` and opens the matching run. |
| [workspaces](../demos/scenarios/workspaces/) | The prompt keeps `[work]` as Alex moves from `billing` to `payments` and then to `orbit-game`. Selecting `home` in `/workspace` changes the provider from LiteLLM to ChatGPT. The picker reads example model names from local configs without contacting either provider. |
| [themes](../demos/scenarios/themes/) | The light recording combines Sage and Blossom. The dark one combines Forest and Nebula. Both finish with the same task list. |

## How it works

[`record.py`](../demos/record.py) builds Theseus and gives each run a temporary
home, config and project under `target/demos/`. The [preset tape](../demos/preset.tape)
selects **Light** or **Dark** through `/themes` before the recording starts.
Both variants use the same actions and [terminal dimensions](../demos/theme.tape)
with matching [light](../demos/light.tape) and [dark](../demos/dark.tape)
terminal palettes and keyboard captions.

When recording a pair, the recorder checks both GIFs before replacing them.
It extends the last frame of the shorter recording so the loops have the same
duration. A browser may start the two files at different times. Use
`--theme light` or `--theme dark` for individual previews and record the
pair together after editing a scenario.

A [local HTTP server](../demos/mock_server.py)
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
  and terminal settings. Type `./start` to open Theseus in the project,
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
- Add the scenario to [showcases.json](../site/showcases.json) with its directory
  name as the ID. Include a title, description, link relative to `docs/` and
  alternative text. Record both themes, update the gallery table above and run
  `target/site-venv/bin/python site/build.py` to verify the pair.
