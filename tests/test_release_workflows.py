"""Publishing must validate the release ref, not rely on an unrelated green main build."""
from pathlib import Path
import json
import re

import pytest

from freehand import __version__

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"


def test_desktop_package_and_lockfile_versions_match_the_cli():
    package = json.loads((ROOT / "desktop" / "package.json").read_text())
    lock = json.loads((ROOT / "desktop" / "package-lock.json").read_text())
    assert package["version"] == __version__
    assert lock["version"] == __version__
    assert lock["packages"][""]["version"] == __version__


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
    commands = ("npm ci", "python3 ../.github/scripts/npm_audit.py", "npm run test:build-deps", "npm run test:updates")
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
    for command in ("npm_audit.py", "npm run test:build-deps", "npm run bundle:cli", "npx tauri build"):
        assert command in package
    bundle = (ROOT / "desktop" / "scripts" / "bundle-cli.sh").read_text()
    assert 'FREEHAND_HOME="$(mktemp -d)" desktop/runtime/freehand/freehand --version' in bundle


def test_publishing_takes_only_the_installer_artifacts_not_test_results():
    publish = job((WORKFLOWS / "desktop-release.yml").read_text(), "publish")
    assert "gh run download '${{ github.run_id }}' --pattern 'Freehand-*' --dir" in publish


def test_windows_installers_leave_the_cli_to_wsl2_and_name_the_source_to_install_there():
    for name in ("desktop-release.yml", "desktop-build.yml"):
        source = (WORKFLOWS / name).read_text()
        assert ("if [ '${{ runner.os }}' != 'Windows' ]; then npm run bundle:cli; "
                "bundle=src-tauri/tauri.bundle.json") in source
        assert 'npx tauri build --config "$bundle"' in source
        assert "FREEHAND_INSTALL_SPEC: git+https://github.com/${{ github.repository }}@${{ github.ref_name }}" in source
        assert "FREEHAND_RELEASE_REPOSITORY: ${{ github.repository }}" in source   # a fork updates to its own
    test_build = (WORKFLOWS / "desktop-build.yml").read_text()
    assert test_build.index("Vampire/setup-wsl@") < test_build.index("Smoke test the built app")
    assert 'FREEHAND_INSTALL_SPEC="$PWD" sh install.sh' in test_build


def test_desktop_release_builds_every_supported_platform():
    import importlib.util
    spec = importlib.util.spec_from_file_location("desktop_release", ROOT / ".github/scripts/desktop_release.py")
    release = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(release)
    every = release.plan("all", False)["include"]
    assert [(t["os"], t["label"]) for t in every] == [
        ("macos-15", "macos-arm64"), ("macos-15-intel", "macos-x64"), ("ubuntu-24.04", "linux-x64"),
        ("ubuntu-24.04-arm", "linux-arm64"), ("windows-2025", "windows-x64")]
    assert {t["label"]: t["bundles"] for t in every}["linux-arm64"] == "deb"
    assert {t["label"]: t["bundles"] for t in every}["windows-x64"] == "nsis,msi"
    assert release.plan("windows-x64", False)["include"] == [every[-1]]
    assert release.plan("windows-x64", True)["include"] == every, "a published release has every platform"
    with pytest.raises(ValueError):
        release.plan("windows-arm64", False)
    release = job((WORKFLOWS / "desktop-release.yml").read_text(), "package")
    for target in every:                                # the test build's platforms are the release's
        assert (f'os: {target["os"]}, label: {target["label"]}, bundles: "{target["bundles"]}", '
                f'updater: {target["updater"]} }}') in release
    test_build = (WORKFLOWS / "desktop-build.yml").read_text()
    assert "${{ secrets" not in test_build and "gh release" not in test_build and "contents: write" not in test_build
    assert "matrix: ${{ fromJSON(needs.plan.outputs.matrix) }}" in test_build


def test_release_collects_installers_and_joins_the_update_feed(tmp_path):
    import importlib.util
    spec = importlib.util.spec_from_file_location("desktop_release", ROOT / ".github/scripts/desktop_release.py")
    release = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(release)
    for label, key, files in (("macos-arm64", "darwin-aarch64", ["macos/Freehand.app.tar.gz", "dmg/Freehand.dmg"]),
                              ("linux-arm64", "linux-aarch64", ["deb/Freehand_0.1.1_arm64.deb",
                                                                "appimage/linuxdeploy-07333c6-x86_64.AppImage"]),
                              ("windows-x64", "windows-x86_64", ["nsis/Freehand_0.1.1_x64-setup.exe",
                                                                 "msi/Freehand_0.1.1_x64_en-US.msi"])):
        bundle = tmp_path / label
        for name in files:
            (bundle / name).parent.mkdir(parents=True, exist_ok=True)
            (bundle / name).write_text("installer")
            if not name.endswith(".dmg"):
                (bundle / (name + ".sig")).write_text(f"signed {name}\n")
        release.collect(bundle, tmp_path / "out", label, key, True)
    out = sorted(path.name for path in (tmp_path / "out").iterdir())
    assert not any(name.startswith("linuxdeploy") for name in out), "a build tool is not a release asset"
    assert "Freehand_macos-arm64.app.tar.gz" in out and "Freehand.dmg" in out
    feed = release.manifest(tmp_path / "out", "0.1.1", "microsoft/FreeHand")
    platforms = feed["platforms"]
    assert platforms["darwin-aarch64"]["url"].endswith("/v0.1.1/Freehand_macos-arm64.app.tar.gz")
    assert platforms["linux-aarch64-deb"] == platforms["linux-aarch64"]
    assert platforms["windows-x86_64"]["url"].endswith("x64-setup.exe")
    assert platforms["windows-x86_64-msi"]["signature"] == "signed msi/Freehand_0.1.1_x64_en-US.msi"
    assert feed["version"] == "0.1.1" and feed["pub_date"].endswith("Z")


def test_desktop_checks_use_the_built_in_channel_and_rosetta_architecture():
    source = (ROOT / "desktop/src-tauri/src/updates.rs").read_text()
    assert 'option_env!("FREEHAND_UPDATE_CHANNEL")' in source and 'None => "preview"' in source
    assert 'option_env!("FREEHAND_MAC_SIGNED") == Some("true")' in source
    assert "sysctl.proc_translated" in source and 'builder.target(format!("darwin-{}", arch()))' in source
    assert "bundle_type()" in source                    # deb, rpm and AppImage each keep their own format
    assert "pick::feed_url(&tag)" in source              # pinned to the chosen release, not GitHub's /latest


def test_desktop_publishing_joins_all_platforms_and_never_lets_builders_upload():
    source = (WORKFLOWS / "desktop-release.yml").read_text()
    package = job(source, "package")
    assert "gh release" not in package and "contents: write" not in package and "GH_TOKEN" not in package
    assert "npm run test:updates" in package
    assert "stapler validate" in package and "spctl --assess" in package
    assert "FREEHAND_UPDATE_CHANNEL: ${{ inputs.channel }}" in package
    assert "FREEHAND_MAC_SIGNED: ${{ !inputs.allow_unsigned }}" in package
    assert package.index("desktop_release.py settings") < package.index("npx tauri build")
    assert "options: [preview, stable]" in source and "default: preview" in source
    assert "group: desktop-release" in source and "cancel-in-progress: false" in source
    publishing = job(source, "publish")
    assert "needs: [checks, package]" in publishing
    assert "if: inputs.publish" in publishing
    assert "always()" not in publishing and "continue-on-error" not in source
    assert publishing.index("desktop_release.py merge") < publishing.index("desktop_release.py publish")
    assert "'${{ github.sha }}'" in publishing and "--clobber" not in source


def test_linux_desktop_release_builds_and_collects_rpm_alongside_existing_formats():
    packaging = job((WORKFLOWS / "desktop-release.yml").read_text(), "package")
    linux = re.search(r"(?ms)^      - name: Install Linux build libraries\n(.*?)(?=^      - )", packaging)
    assert linux and "if: runner.os == 'Linux'" in linux.group(1) and "rpm xz-utils" in linux.group(1)
    assert 'label: linux-x64, bundles: "deb,appimage,rpm"' in packaging
    assert packaging.index("Install Linux build libraries") < packaging.index("npm run bundle:cli")
    conf = json.loads((ROOT / "desktop/src-tauri/tauri.conf.json").read_text())
    assert conf["bundle"]["publisher"] == "Microsoft Corporation"
    assert conf["bundle"]["homepage"] == "https://github.com/microsoft/FreeHand"


def test_release_settings_and_publishing_never_overwrite(tmp_path):
    import importlib.util
    spec = importlib.util.spec_from_file_location("desktop_release", ROOT / ".github/scripts/desktop_release.py")
    release = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(release)
    release.settings("0.2.0", "stable", True)
    release.settings("0.2.0-beta.1", "preview", False)
    for bad in (("0.2.0", "stable", False), ("0.2.0-beta.1", "stable", True), ("0.2", "preview", True),
                ("0.2.0", "nightly", True)):
        with pytest.raises(ValueError):
            release.settings(*bad)
    commit = "a" * 40

    def gh(existing, tag_commit=None):
        calls = []

        def run(args, **_):
            calls.append(args)
            out = "[]"
            if "releases?per_page=100" in args[-1]:
                out = json.dumps([[{"tag_name": existing}]])
            elif "matching-refs" in args[-1] and tag_commit:
                out = json.dumps([{"ref": "refs/tags/v0.2.0", "object": {"type": "commit", "sha": tag_commit}}])
            return type("Result", (), {"stdout": out})()
        return calls, run

    out = tmp_path / "release"
    out.mkdir()
    (out / "Freehand_0.2.0_amd64.deb").write_text("deb")
    calls, run = gh("v0.2.0")
    with pytest.raises(ValueError, match="already exists"):
        release.publish(out, "0.2.0", "preview", False, "me/repo", commit, run=run)
    calls, run = gh("v0.1.0", tag_commit="b" * 40)
    with pytest.raises(ValueError, match="another commit"):
        release.publish(out, "0.2.0", "preview", False, "me/repo", commit, run=run)
    calls, run = gh("v0.1.0", tag_commit=commit)
    release.publish(out, "0.2.0", "preview", False, "me/repo", commit, run=run)
    create = calls[-1]
    assert create[:3] == ["gh", "release", "create"] and "--draft" in create and "--prerelease" in create
    assert create[create.index("--target") + 1] == commit
    assert "no in-place Mac updates" in create[create.index("--notes") + 1]
