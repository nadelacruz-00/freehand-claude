"""Publishing must validate the release ref, not rely on an unrelated green main build."""
from pathlib import Path
import json
import re

import pytest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"


def job(source, name):
    match = re.search(rf"(?ms)^  {re.escape(name)}:\n(.*?)(?=^  [\w-]+:\n|\Z)", source)
    assert match, f"Missing workflow job: {name}"
    return match.group(1)


@pytest.mark.parametrize("workflow,publisher", [("release.yml", "pypi"), ("desktop-release.yml", "package")])
def test_publishers_require_the_shared_checks_on_the_release_ref(workflow, publisher):
    source = (WORKFLOWS / workflow).read_text()
    checks = job(source, "checks")
    assert checks.strip() == "uses: ./.github/workflows/ci.yml"
    publishing = job(source, publisher)
    assert "    needs: checks\n" in publishing
    assert not re.search(r"^    (if|continue-on-error):", publishing, re.MULTILINE)
    assert "ref:" not in source


def test_shared_checks_cover_supported_platforms_browser_runtime_install_and_dependencies():
    source = (WORKFLOWS / "ci.yml").read_text()
    assert "  workflow_call:\n" in source
    tests = job(source, "core")
    assert "os: [ubuntu-latest, macos-latest]" in tests
    assert 'python: ["3.10", "3.14"]' in tests
    assert "pytest -q --suite=core" in tests
    quality = job(source, "quality")
    for command in ("pyflakes src tests .github/scripts", "node --check", "uv build", "actionlint"):
        assert command in quality
    browser = job(source, "browser")
    assert "--suite=browser --require-browser" in browser
    assert "os: [ubuntu-latest, macos-latest]" in browser
    assert "shard: [1, 2, 3]" in browser
    assert "--shard=${{ matrix.shard }}/3" in browser
    assert "--python 3.9" in job(source, "runtime-python39")
    assert 'sh install.sh' in job(source, "install-script")
    dependencies = job(source, "desktop-dependencies")
    commands = ("npm ci", "npm audit --audit-level=moderate", "npm run test:build-deps")
    positions = [dependencies.index(command) for command in commands]
    assert positions == sorted(positions)
    assert "--omit" not in dependencies
    assert "cargo test --locked -p freehand-desktop-core" in dependencies
    assert "cargo check --locked -p freehand-desktop" in dependencies
    assert "continue-on-error" not in source


def test_the_desktop_lockfiles_hold_tauri_and_no_electron():
    lock = json.loads((ROOT / "desktop" / "package-lock.json").read_text())
    names = {path.rsplit("node_modules/", 1)[-1] for path in lock["packages"]}
    assert "@tauri-apps/cli" in names
    assert not {name for name in names if "electron" in name}
    cargo = (ROOT / "desktop" / "Cargo.lock").read_text()
    assert 'name = "tauri"' in cargo and 'name = "freehand-desktop-core"' in cargo


def test_desktop_build_node_requirement_matches_the_toolchain_and_docs():
    package = json.loads((ROOT / "desktop" / "package.json").read_text())
    assert package["engines"]["node"] == ">=22.12.0"
    for workflow in ("ci.yml", "desktop-release.yml"):
        source = (WORKFLOWS / workflow).read_text()
        assert re.search(r"node-version: [\"']22[\"']", source)
        assert not re.search(r"node-version: [\"']20[\"']", source)
    for name in ("README.md", "README.zh-CN.md", "desktop/README.md"):
        source = (ROOT / name).read_text()
        assert "Node 22.12" in source
        assert "coming soon" in source and "Linux" in source


def test_workflows_declare_least_privilege_permissions_and_pin_third_party_actions():
    sha_ref = re.compile(r"uses:\s+[\w.-]+/[\w.-]+@[0-9a-f]{40}\b")
    for path in sorted(WORKFLOWS.glob("*.yml")):
        source = path.read_text()
        assert re.search(r"(?m)^permissions:\n  contents: read\n", source), path.name
        for line in source.splitlines():
            stripped = line.strip()
            if stripped.startswith("- uses:") or stripped.startswith("uses:"):
                if "./.github/" in stripped:
                    continue
                assert sha_ref.search(stripped), (path.name, stripped)
    desktop_release = (WORKFLOWS / "desktop-release.yml").read_text()
    # the notarization key is written to a file only its job can read, and never put in the log
    assert '(umask 077; printf \'%s\' "$APPLE_API_KEY_CONTENT" > "$key")' in desktop_release
    assert 'echo "APPLE_API_KEY_PATH=$key" >> "$GITHUB_ENV"' in desktop_release
    assert re.search(r"(?ms)allow_unsigned:.*?default:\s*false\b", desktop_release)
    assert "if: runner.os == 'macOS' && !inputs.allow_unsigned" in desktop_release


def test_one_required_result_checks_skips_and_failures_without_skipping_the_workflow():
    source = (WORKFLOWS / "ci.yml").read_text()
    assert "paths-ignore:" not in source and "paths:" not in source.split("jobs:")[0]
    assert "cancel-in-progress:" in source and "github.event_name == 'pull_request'" in source
    assert "group: ci-${{ github.workflow }}-" in source
    result = job(source, "result")
    assert "name: CI result" in result and "if: always()" in result
    checks = re.findall(r"^  ([\w-]+):$", source.split("jobs:", 1)[1], re.MULTILINE)
    needs = re.search(r"needs: \[([^]]+)\]", result).group(1).split(", ")
    assert set(needs) == set(checks) - {"result"}
    assert "toJSON(needs)" in result and "ci.py result" in result
    for name in set(needs) - {"scope", "quality"}:
        source_job = job(source, name)
        assert "needs: [scope, quality]" in source_job
        assert "if: needs.scope.outputs.full == 'true'" in source_job
    for name in ("core", "browser"):
        source_job = job(source, name)
        assert "--durations=20" in source_job and "--junitxml=" in source_job
        assert "if: always()" in source_job and "actions/upload-artifact@" in source_job


def test_packaging_uses_validated_sources_and_smoke_tests_the_native_bundle_instead_of_repeating_pytest():
    source = (WORKFLOWS / "desktop-release.yml").read_text()
    package = job(source, "package")
    assert "needs: checks" in package
    assert "pytest" not in package and "pyflakes" not in package
    for command in ("npm audit", "npm run test:build-deps", "npm run bundle:cli", "npx tauri build"):
        assert command in package
    bundle = (ROOT / "desktop" / "scripts" / "bundle-cli.sh").read_text()
    assert 'FREEHAND_HOME="$(mktemp -d)" desktop/runtime/freehand/freehand --version' in bundle


def test_desktop_release_builds_every_supported_platform():
    package = job((WORKFLOWS / "desktop-release.yml").read_text(), "package")
    for os_name, label in (("macos-15", "macos-arm64"), ("macos-15-intel", "macos-x64"), ("ubuntu-24.04", "linux-x64"),
                           ("ubuntu-24.04-arm", "linux-arm64"), ("windows-2025", "windows-x64")):
        assert f"os: {os_name}, label: {label}," in package
    assert 'bundles: "deb", updater: linux-aarch64' in package
    assert 'bundles: "nsis,msi", updater: windows-x86_64' in package


def test_release_collects_installers_and_joins_the_update_feed(tmp_path):
    import importlib.util
    spec = importlib.util.spec_from_file_location("desktop_release", ROOT / ".github/scripts/desktop_release.py")
    release = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(release)
    for label, key, files in (("macos-arm64", "darwin-aarch64", ["macos/Freehand.app.tar.gz", "dmg/Freehand.dmg"]),
                              ("linux-arm64", "linux-aarch64", ["deb/Freehand_0.1.1_arm64.deb"]),
                              ("windows-x64", "windows-x86_64", ["nsis/Freehand_0.1.1_x64-setup.exe",
                                                                 "msi/Freehand_0.1.1_x64_en-US.msi"])):
        bundle = tmp_path / label
        for name in files:
            (bundle / name).parent.mkdir(parents=True, exist_ok=True)
            (bundle / name).write_text("installer")
            if not name.endswith(".dmg"):
                (bundle / (name + ".sig")).write_text(f"signed {name}\n")
        release.collect(bundle, tmp_path / "out", label, key)
    out = sorted(path.name for path in (tmp_path / "out").iterdir())
    assert "Freehand_macos-arm64.app.tar.gz" in out and "Freehand.dmg" in out
    feed = release.manifest(tmp_path / "out", "0.1.1", "microsoft/FreeHand")
    platforms = feed["platforms"]
    assert platforms["darwin-aarch64"]["url"].endswith("/v0.1.1/Freehand_macos-arm64.app.tar.gz")
    assert platforms["linux-aarch64-deb"] == platforms["linux-aarch64"]
    assert platforms["windows-x86_64"]["url"].endswith("x64-setup.exe")
    assert platforms["windows-x86_64-msi"]["signature"] == "signed msi/Freehand_0.1.1_x64_en-US.msi"
    assert feed["version"] == "0.1.1" and feed["pub_date"].endswith("Z")
