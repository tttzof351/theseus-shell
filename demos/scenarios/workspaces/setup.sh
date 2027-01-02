mkdir -p ../payments ../orbit-game/{assets,levels,src}
theseus --create-workspace work --clone default
theseus --create-workspace home --clone default
python3 - <<'PY'
import json
from pathlib import Path

root = Path.home() / ".theseus"
# The picker reads saved model names locally. No credentials or API calls.
default = root / "config.jsonc"
config = json.loads(default.read_text())
config["llm_request_settings"]["provider"] = "openrouter"
default.write_text(json.dumps(config, indent=2))
for name, provider, model in [
    ("work", "litellm", "GLM-5.4"),
    ("home", "chatgpt", "GPT-6.3 Astra"),
]:
    path = root / "workspaces" / name / "config.jsonc"
    config = json.loads(path.read_text())
    llm = config["llm_request_settings"]
    llm["provider"] = provider
    llm[provider]["body"]["model"] = model
    if provider == "litellm":
        llm[provider]["base_url"] = "https://gateway.corp.example/v1"
    else:
        llm[provider]["account"] = "00000000-0000-4000-8000-000000000001"
    path.write_text(json.dumps(config, indent=2))
PY
theseus /workspace work >/dev/null
