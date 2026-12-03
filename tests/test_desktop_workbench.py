"""Desktop shell contracts: its window-free logic in Rust, its permissions, and its signed release configuration."""
from pathlib import Path
import json
import os
import re
import shutil
import subprocess

import pytest

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "desktop"
SHELL = (DESKTOP / "src-tauri" / "src" / "shell.rs").read_text()


def test_desktop_core_logic():
    # state, draft recovery, shortcuts, CLI lookup, the source-run UI proxy and the notice's place
    cargo = shutil.which("cargo")
    if not cargo:
        pytest.skip("cargo is not installed")
    result = subprocess.run([cargo, "test", "--quiet", "--manifest-path", str(DESKTOP / "core" / "Cargo.toml")],
                            capture_output=True, text=True, timeout=600,
                            env={**os.environ, "CARGO_TERM_COLOR": "never"})
    assert result.returncode == 0, result.stdout + result.stderr


def commands(source):
    return re.findall(r"#\[tauri::command\]\n(?:async )?fn (\w+)\((.*?)\n\}", source, re.S)


def test_every_command_checks_its_window_and_only_its_window_may_call_it():
    found = commands(SHELL)
    assert len(found) > 20
    for name, body in found:
        assert "trusted(&webview" in body or "from(&webview" in body, name
    names = {name for name, _ in found}
    build = (DESKTOP / "src-tauri" / "build.rs").read_text()
    assert set(re.findall(r'"(\w+)"', build.split("COMMANDS")[1].split("];")[0])) == names
    handler = re.search(r"generate_handler!\[(.*?)\]", SHELL, re.S).group(1)
    assert {name.strip() for name in handler.split(",") if name.strip()} == names
    granted = {}
    for path in (DESKTOP / "src-tauri" / "capabilities").glob("*.json"):
        capability = json.loads(path.read_text())
        assert capability["windows"] == [capability["identifier"]]
        granted[capability["identifier"]] = {p.removeprefix("allow-").replace("-", "_")
                                             for p in capability["permissions"]}
    assert set().union(*granted.values()) == names
    assert granted["notice"] == {"notice_resize", "notice_open", "notice_cards"}
    assert granted["recovery"] == {"recovery_details", "recovery_choice"}
    remote = json.loads((DESKTOP / "src-tauri" / "capabilities" / "main.json").read_text())["remote"]["urls"]
    assert remote == ["http://127.0.0.1:*"], "the page is the local service's, never another site"
    for name, body in found:
        if name in granted["notice"] | granted["recovery"]:
            assert "from(&webview" in body, name
        else:
            assert "trusted(&webview" in body, name


def test_packaging_includes_cli_and_signed_release_configuration():
    conf = json.loads((DESKTOP / "src-tauri" / "tauri.conf.json").read_text())
    # released under Microsoft's name: installed copies update in place only while this stays the same
    assert conf["identifier"] == "com.microsoft.freehand"
    assert conf["version"] == "../package.json"
    assert conf["bundle"]["macOS"]["hardenedRuntime"] is True
    assert conf["bundle"]["macOS"].get("signingIdentity") != "-"
    assert conf["plugins"]["updater"]["endpoints"][0].startswith("https://github.com/microsoft/FreeHand/releases/")
    bundle = json.loads((DESKTOP / "src-tauri" / "tauri.bundle.json").read_text())
    assert bundle["bundle"]["resources"] == {"../runtime/freehand/": "freehand/"}
    package = json.loads((DESKTOP / "package.json").read_text())
    assert "bundle:cli" in package["scripts"]["dist"] and "tauri.bundle.json" in package["scripts"]["dist"]
    dev = (DESKTOP / "scripts" / "dev-app.js").read_text()
    assert '"--features", "development"' in dev and 'signingIdentity: "-"' in dev
    updates = (DESKTOP / "src-tauri" / "src" / "updates.rs").read_text()
    assert "if shell.development" in updates and "!signed_feed(app)" in updates
    assert updates.index('"Download", "Later"') < updates.index("update.download(")      # asks before downloading
    assert updates.index('"busy"') < updates.index("update.install(")                  # and waits for running work
    cli = (DESKTOP / "core" / "src" / "cli.rs").read_text()
    assert cli.index('resources.join("freehand")') < cli.index("split_paths")


def test_the_window_appears_with_its_first_frame_not_as_an_empty_window_before_it():
    assert ".visible(false)" in SHELL and "PageLoadEvent::Finished" in SHELL
    assert "a page that failed to load, or never drew, still gets its window" in SHELL
    assert "tauri::Theme::Dark" in SHELL                       # and its colour until then is the system's
