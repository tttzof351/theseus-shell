#!/usr/bin/env python3
"""Record the website and README demos, or exercise the same VHS tapes without rendering GIFs."""

import argparse
from copy import deepcopy
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile

from mock_server import serve

DEMOS = Path(__file__).resolve().parent
ROOT = DEMOS.parent
TARGET = ROOT / "target"
SCENARIOS = DEMOS / "scenarios"


def run(*cmd, cwd, env=None, timeout=180):
    subprocess.run(cmd, cwd=cwd, env=env, check=True, timeout=timeout)


def environment(home):
    env = dict(
        HOME=str(home), USER="alex", LOGNAME="alex", SHELL="/bin/bash",
        PATH=f"{TARGET / 'debug'}:{os.environ['PATH']}",
        LANG="en_US.UTF-8", TERM="xterm-256color", GIT_CEILING_DIRECTORIES=str(home),
        PYTHONDONTWRITEBYTECODE="1",
    )
    if "RUSTUP_HOME" in os.environ or (Path.home() / ".rustup").exists():
        env["RUSTUP_HOME"] = os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup"))

    return env


def launcher(work, project, env):
    home = work / "home"
    # Only explicitly selected variables reach Theseus, including in the plain CLI demo.
    clean = shlex.join(["env", "-i", *(f"{k}={v}" for k, v in env.items())])
    start = work / "start"
    start.write_text(f"""#!/bin/bash
set -e
cd {shlex.quote(str(project))}
case "$1" in
    home) cd {shlex.quote(str(home))} ;;
    bash) exec {clean} 'PS1=\\[\\033[1;36m\\]$\\[\\033[0m\\] ' /bin/bash --noprofile --norc -i ;;
esac
exec {clean} theseus
""")
    start.chmod(0o700)


def settings(theme):
    return (DEMOS / "theme.tape").read_text() + (DEMOS / f"{theme}.tape").read_text()


def themed_config(work, theme):
    # Let Theseus expand its built-in preset once, then give each demo a fresh copy.
    home = work / "home"
    project = home / "preview"
    project.mkdir(parents=True)
    launcher(work, project, environment(home))
    actions = (DEMOS / "preset.tape").read_text().format(preset=theme.title())
    tape = "Output trace.txt\n" + settings(theme) + actions
    (work / "apply.tape").write_text(tape)
    run("vhs", "-q", "apply.tape", cwd=work)
    config = json.loads((home / ".theseus/config.jsonc").read_text())
    if not config["shell_settings"]["background"]:
        raise ValueError(f"failed to apply {theme} preset")
    return config


def prepare(scenario, work, endpoint, models, config):
    home = work / "home"
    sources = [p for p in (scenario / "project").iterdir() if p.is_dir()]
    if len(sources) != 1:
        raise ValueError(f"{scenario.name}/project needs exactly one sample directory")
    source = sources[0]
    project = home / "Projects" / source.name
    shutil.copytree(source, project)
    env = environment(home)
    launcher(work, project, env)
    path = home / ".theseus" / "config.jsonc"
    path.parent.mkdir()
    llm = config["llm_request_settings"]
    llm["provider"] = "openrouter"
    for model in models:
        llm["openrouter"].update(
            base_url=endpoint, retries=1,
            body={"model": f"demo/{model}", "stream": False, "tool_choice": "auto"},
            header={"Authorization": "Bearer demo", "Content-Type": "application/json"},
        )
        dest = path if model == "default" else project / "ci.jsonc"
        dest.write_text(json.dumps(config, indent=2))

    setup = scenario / "setup.sh"
    if setup.exists():
        run("/bin/bash", "-eu", setup, cwd=project, env=env)

    return project


def record(scenario, work, check, theme, config):
    responses = scenario / "responses.json"
    steps = json.loads(responses.read_text())["steps"] if responses.exists() else []
    models = {"default", *(step.get("model", "default") for step in steps)}
    if not models <= {"default", "ci"}:
        raise ValueError("only the default and ci models are supported")
    output = "trace.txt" if check else "raw.gif"
    actions = (scenario / "demo.tape").read_text()
    terminal, messages = ("Sage", "Blossom") if theme == "light" else ("Forest", "Nebula")
    actions = actions.replace("{terminal}", terminal).replace("{messages}", messages)
    crop = re.match(r"^# Crop (\d+)\n", actions)
    if not crop:
        raise ValueError(f"{scenario.name}/demo.tape must start with # Crop HEIGHT")
    height = int(crop[1])
    if check:
        # Keep the screen checkpoints but skip most presentation delays.
        actions = re.sub(r"^Sleep .+$", "Sleep 180ms", actions, flags=re.M)
        actions = re.sub(r"^Type(?:@\d+ms)? ", "Type@5ms ", actions, flags=re.M)
    tape = f"Output {output}\n" + settings(theme) + actions
    (work / "recording.tape").write_text(tape)
    with serve(steps) as endpoint:
        project = prepare(scenario, work, endpoint, models, deepcopy(config))
        lock = project / "Cargo.lock"
        before = lock.read_bytes() if lock.exists() else None
        run("vhs", "-q", "recording.tape", cwd=work)
        if before is not None and lock.read_bytes() != before:
            raise ValueError("demo changed Cargo.lock")
    if check:
        return
    # Keep the startup screen out of scrollback for VHS Wait+Screen, then
    # remove the empty rows below this particular demo.
    gif = work / "demo.gif"
    run("ffmpeg", "-v", "error", "-xerror", "-i", output, "-filter_complex",
        f"crop=iw:{height}:0:0:exact=1,split[a][b];[a]palettegen[p];[b][p]paletteuse=dither=none",
        "-loop", "0", gif, cwd=work)
    footer = scenario / "footer.mjs"
    if footer.exists():
        run("node", footer, theme, cwd=work)
        gif = work / "final.gif"
    run("ffmpeg", "-v", "error", "-xerror", "-i", gif, "-f", "null", "-", cwd=work)
    return gif


def loop_timing(gif):
    # GIF packet timestamps and delays are in hundredths of a second.
    data = subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0",
        "-show_entries", "packet=pts,duration", "-of", "json", gif,
    ], timeout=30)
    last = json.loads(data)["packets"][-1]
    return last["pts"] + last["duration"], last["duration"]


def align_loops(light, dark):
    # Real commands take slightly different amounts of time on each run.
    # Hold the last frame of the shorter GIF without re-encoding the frames.
    timings = [(loop_timing(gif), gif) for gif in (light, dark)]
    ((short, delay), gif), ((long, _), _) = sorted(timings)
    if short == long:
        return
    aligned = gif.with_name("aligned.gif")
    run("ffmpeg", "-v", "error", "-xerror", "-i", gif, "-c:v", "copy",
        "-loop", "0", "-final_delay", str(delay + long - short), aligned, cwd=gif.parent)
    if loop_timing(aligned)[0] != long:
        raise ValueError("failed to match GIF loop durations")
    aligned.replace(gif)


def main():
    names = sorted(t.parent.name for t in SCENARIOS.glob("*/demo.tape"))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scenario", nargs="?", choices=names)
    parser.add_argument("--check", action="store_true", help="run tapes without updating assets")
    parser.add_argument("--theme", choices=["light", "dark", "both"], default="both")
    args = parser.parse_args()
    run("cargo", "build", "--locked", "--bin", "theseus", "--target-dir", TARGET,
        cwd=ROOT, timeout=600)
    parent = TARGET / "demos"
    parent.mkdir(exist_ok=True)
    themes = ["light", "dark"] if args.theme == "both" else [args.theme]
    configs = {}
    for theme in themes:
        with tempfile.TemporaryDirectory(dir=parent, prefix="preset-") as work:
            configs[theme] = themed_config(Path(work), theme)
    for name in [args.scenario] if args.scenario else names:
        with tempfile.TemporaryDirectory(dir=parent, prefix="run-") as work:
            gifs = {}
            for theme, config in configs.items():
                print(f"{'Checking' if args.check else 'Recording'} {name} ({theme})", flush=True)
                variant = Path(work) / theme
                variant.mkdir()
                gifs[theme] = record(SCENARIOS / name, variant, args.check, theme, config)
                print(f"OK {name} ({theme})", flush=True)
            if args.check:
                continue
            if args.theme == "both":
                align_loops(gifs["light"], gifs["dark"])
            for theme, gif in gifs.items():
                suffix = "-dark" if theme == "dark" else ""
                gif.replace(ROOT / "assets" / f"{name}{suffix}.gif")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        sys.exit(f"Demo failed: {exc}")
