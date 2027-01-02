"""Build the static GitHub Pages site from the gallery and Markdown documentation."""

import json
import shutil
import struct
from pathlib import Path
from string import Template

from articles import build_articles, navigation
from check_links import check_links

SITE = Path(__file__).resolve().parent
ROOT = SITE.parent
OUT = ROOT / "target" / "site"


def dimensions(path):
    with path.open("rb") as f:
        header = f.read(10)
    if len(header) != 10 or header[:6] not in (b"GIF87a", b"GIF89a"):
        raise ValueError(f"Invalid GIF header in {path}")
    return struct.unpack("<HH", header[6:])


def build():
    demos = json.loads((SITE / "showcases.json").read_text(encoding="utf-8"))
    scenarios = {t.parent.name for t in (ROOT / "demos/scenarios").glob("*/demo.tape")}
    if not demos or {d["id"] for d in demos} != scenarios or len(demos) != len(scenarios):
        raise ValueError("Expected one gallery entry per scenario in demos/scenarios")

    groups, routes = navigation()
    assets = ROOT / "assets"
    files = [assets / "theseus-logo-l5.svg"]
    for demo in demos:
        name = demo["id"]
        if not all(demo.get(k) for k in ("title", "description", "alt", "doc")):
            raise ValueError(f"Incomplete gallery entry for {name}")
        article, separator, fragment = demo["doc"].partition("#")
        if article not in routes:
            raise ValueError(f"Unknown documentation for {name}: {article}")
        demo["doc"] = routes[article] + separator + fragment
        light, dark = assets / f"{name}.gif", assets / f"{name}-dark.gif"
        size = dimensions(light)
        if size != dimensions(dark):
            raise ValueError(f"Light and dark recordings of {name} have different dimensions")
        demo["width"], demo["height"] = size
        files.extend([light, dark])

    if OUT.exists():
        shutil.rmtree(OUT)
    (OUT / "assets").mkdir(parents=True)
    layout = Template((SITE / "templates/layout.html").read_text(encoding="utf-8"))
    home = layout.substitute(
        root="./", title="Theseus — A shell with a built-in AI agent",
        description="Run shell commands, ask about their output and fix errors from the same prompt. Explore Theseus demos for macOS and Linux.",
        resources='  <script src="main.js" defer></script>',
        content=(SITE / "templates/home.html").read_text(encoding="utf-8"),
    )
    (OUT / "index.html").write_text(home, encoding="utf-8")
    build_articles(OUT, layout, groups, routes)
    for name in ("styles.css", "shared.js", "docs.css", "docs.js"):
        shutil.copyfile(SITE / name, OUT / name)
    shutil.copytree(SITE / "fonts", OUT / "fonts")
    script = (SITE / "main.js").read_text(encoding="utf-8")
    (OUT / "main.js").write_text(f"const demos = {json.dumps(demos)};\n{script}", encoding="utf-8")
    for path in files:
        shutil.copyfile(path, OUT / "assets" / path.name)
    check_links(OUT, demos)
    print(f"Built and checked {len(routes)} articles and {len(demos)} demo pairs in {OUT}")


if __name__ == "__main__":
    build()
