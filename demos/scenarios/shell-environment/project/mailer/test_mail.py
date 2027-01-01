import os
import sys
from pathlib import Path

import mailer


def test_sandbox():
    python = Path(sys.executable).relative_to(Path.cwd())
    print(f"Python: {python}   APP_ENV={os.environ['APP_ENV']}")
    assert mailer.SANDBOX, 'Sandbox off'
