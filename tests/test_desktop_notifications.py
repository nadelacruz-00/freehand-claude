"""The desktop page bridge and the notice's chime, run in Node with the shell's IPC stubbed; no model APIs."""
from pathlib import Path
import shutil
import subprocess

import pytest


@pytest.mark.parametrize("script", ["desktop_bridge.js", "desktop_notice_sound.js"])
def test_desktop_scripts(script):
    node = shutil.which("node")
    if not node:
        pytest.skip("Node is not installed")
    result = subprocess.run([node, str(Path(__file__).with_name(script))], capture_output=True, text=True, timeout=15)
    assert result.returncode == 0, result.stdout + result.stderr
    assert result.stdout == "ok\n"
