#!/usr/bin/env python3
"""Record the README demos, or exercise the same VHS tapes without rendering GIFs."""

import argparse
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


def prepare(scenario, work, endpoint, models):
    home = work / "home"
    sources = [p for p in (scenario / "project").iterdir() if p.is_dir()]
    if len(sources) != 1:
        raise ValueError(f"{scenario.name}/project needs exactly one sample directory")
    source = sources[0]
    project = home / "Projects" / source.name
    shutil.copytree(source, project)
    env = dict(
        HOME=str(home), USER="alex", LOGNAME="alex", SHELL="/bin/bash",
        PATH=f"{TARGET / 'debug'}:{os.environ['PATH']}",
        LANG="en_US.UTF-8", TERM="xterm-256color", GIT_CEILING_DIRECTORIES=str(home),
        PYTHONDONTWRITEBYTECODE="1",
    )
    if "RUSTUP_HOME" in os.environ or (Path.home() / ".rustup").exists():
        env["RUSTUP_HOME"] = os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup"))

    # Generate a fresh config with this binary's defaults, including any new fields.
    subprocess.run(
        ["theseus", "true"], cwd=project, env=env, check=True,
        stdout=subprocess.DEVNULL, timeout=15,
    )
    path = home / ".theseus" / "config.jsonc"
    config = json.loads(path.read_text())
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
    return project


def record(scenario, work, check):
    responses = scenario / "responses.json"
    steps = json.loads(responses.read_text())["steps"] if responses.exists() else []
    models = {"default", *(step.get("model", "default") for step in steps)}
    if not models <= {"default", "ci"}:
        raise ValueError("only the default and ci models are supported")
    output = "trace.txt" if check else "raw.gif"
    actions = (scenario / "demo.tape").read_text()
    crop = re.match(r"^# Crop (\d+)\n", actions)
    if not crop:
        raise ValueError(f"{scenario.name}/demo.tape must start with # Crop HEIGHT")
    height = int(crop[1])
    if check:
        # Keep the screen checkpoints but skip most presentation delays.
        actions = re.sub(r"^Sleep .+$", "Sleep 180ms", actions, flags=re.M)
        actions = re.sub(r"^Type(?:@\d+ms)? ", "Type@5ms ", actions, flags=re.M)
    tape = f"Output {output}\n" + (DEMOS / "theme.tape").read_text() + actions
    (work / "recording.tape").write_text(tape)
    with serve(steps) as endpoint:
        project = prepare(scenario, work, endpoint, models)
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
        run("node", footer, cwd=work)
        gif = work / "final.gif"
    run("ffmpeg", "-v", "error", "-xerror", "-i", gif, "-f", "null", "-", cwd=work)
    gif.replace(ROOT / "assets" / f"{scenario.name}.gif")


def main():
    names = sorted(t.parent.name for t in SCENARIOS.glob("*/demo.tape"))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scenario", nargs="?", choices=names)
    parser.add_argument("--check", action="store_true", help="run tapes without updating assets")
    args = parser.parse_args()
    run("cargo", "build", "--locked", "--bin", "theseus", "--target-dir", TARGET,
        cwd=ROOT, timeout=600)
    parent = TARGET / "demos"
    parent.mkdir(exist_ok=True)
    for name in [args.scenario] if args.scenario else names:
        print(f"{'Checking' if args.check else 'Recording'} {name}", flush=True)
        with tempfile.TemporaryDirectory(dir=parent, prefix="run-") as work:
            record(SCENARIOS / name, Path(work), args.check)
        print(f"OK {name}", flush=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        sys.exit(f"Demo failed: {exc}")
