theseus --create-workspace work --clone default
python3 - <<'PY'
import json
from pathlib import Path

root = Path.home() / ".theseus"
for workspace, env in [(root, "local"), (root / "workspaces/work", "staging")]:
    path = workspace / "config.jsonc"
    config = json.loads(path.read_text())
    config["workspace_settings"]["env"] = {"APP_ENV": env}
    path.write_text(json.dumps(config, indent=2))
PY
