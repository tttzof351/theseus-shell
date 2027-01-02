"""Build the static GitHub Pages site using only the Python standard library."""

import json
import shutil
import struct
from pathlib import Path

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

    assets = ROOT / "assets"
    files = [assets / "theseus-logo-l5.svg"]
    for demo in demos:
        name = demo["id"]
        if not all(demo.get(k) for k in ("title", "description", "alt", "doc")):
            raise ValueError(f"Incomplete gallery entry for {name}")
        if not (ROOT / "docs" / demo["doc"].split("#")[0]).is_file():
            raise ValueError(f"Missing documentation for {name}")
        light, dark = assets / f"{name}.gif", assets / f"{name}-dark.gif"
        size = dimensions(light)
        if size != dimensions(dark):
            raise ValueError(f"Light and dark recordings of {name} have different dimensions")
        demo["width"], demo["height"] = size
        files.extend([light, dark])

    if OUT.exists():
        shutil.rmtree(OUT)
    (OUT / "assets").mkdir(parents=True)
    for name in ("index.html", "styles.css"):
        shutil.copyfile(SITE / name, OUT / name)
    shutil.copytree(SITE / "fonts", OUT / "fonts")
    script = (SITE / "main.js").read_text(encoding="utf-8")
    (OUT / "main.js").write_text(f"const demos = {json.dumps(demos)};\n{script}", encoding="utf-8")
    for path in files:
        shutil.copyfile(path, OUT / "assets" / path.name)
    print(f"Built {len(demos)} demo pairs in {OUT}")


if __name__ == "__main__":
    build()
