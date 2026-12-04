"""Collect the desktop installers of one release job, join every job into one verified release, and publish it.

    desktop_release.py plan TARGETS PUBLISH
    desktop_release.py settings VERSION CHANNEL MAC_SIGNED
    desktop_release.py collect BUNDLE_DIR OUT_DIR LABEL UPDATER_KEY MAC_SIGNED
    desktop_release.py merge ARTIFACTS_DIR OUT_DIR VERSION CHANNEL MAC_SIGNED REPOSITORY
    desktop_release.py publish OUT_DIR VERSION CHANNEL MAC_SIGNED REPOSITORY COMMIT
"""
from __future__ import annotations

import datetime
import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

INSTALLERS = (".dmg", ".deb", ".rpm", ".AppImage", ".msi", "-setup.exe", ".app.tar.gz")
SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$")


TARGETS = [
    {"os": "macos-15", "label": "macos-arm64", "bundles": "app,dmg", "updater": "darwin-aarch64"},
    {"os": "macos-15-intel", "label": "macos-x64", "bundles": "app,dmg", "updater": "darwin-x86_64"},
    {"os": "ubuntu-24.04", "label": "linux-x64", "bundles": "deb,appimage,rpm", "updater": "linux-x86_64"},
    {"os": "ubuntu-24.04-arm", "label": "linux-arm64", "bundles": "deb", "updater": "linux-aarch64"},
    {"os": "windows-2025", "label": "windows-x64", "bundles": "nsis,msi", "updater": "windows-x86_64"},
]


def plan(targets: str, publish: bool) -> dict:
    """The package jobs to run. A published release always has every platform: one draft holds them all."""
    wanted = {name.strip() for name in targets.split(",") if name.strip()}
    if publish or wanted in ({"all"}, set()):
        return {"include": TARGETS}
    unknown = wanted - {target["label"] for target in TARGETS}
    if unknown:
        raise ValueError(f"Unknown targets: {', '.join(sorted(unknown))}")
    return {"include": [target for target in TARGETS if target["label"] in wanted]}


def settings(version: str, channel: str, mac_signed: bool) -> None:
    """A stable release needs a stable version and Developer ID signed Mac builds; preview takes either."""
    match = SEMVER.match(version)
    if not match or channel not in ("preview", "stable"):
        raise ValueError("Invalid release settings")
    if channel == "stable" and (not mac_signed or match.group(4)):
        raise ValueError("Stable releases require signed macOS builds and a stable version")


def kind(name: str) -> str | None:
    for suffix, installer in ((".app.tar.gz", "app"), (".AppImage", "appimage"), (".deb", "deb"), (".rpm", "rpm"),
                              ("-setup.exe", "nsis"), (".msi", "msi")):
        if name.endswith(suffix):
            return installer
    return None


def collect(bundle: Path, out: Path, label: str, key: str, mac_signed: bool = True) -> dict:
    """Copies installers (and their update signatures) to *out*; returns this job's updater entries."""
    out.mkdir(parents=True, exist_ok=True)
    entries: dict[str, dict[str, str]] = {}
    # only Freehand's own: the bundle folder also keeps tools that Tauri downloads, such as linuxdeploy's AppImage
    for file in sorted(p for p in bundle.rglob("*") if p.is_file() and p.name.startswith("Freehand")
                       and p.name.endswith(INSTALLERS)):
        # both macOS jobs name their update archive Freehand.app.tar.gz: one release needs them apart
        name = f"Freehand_{label}.app.tar.gz" if file.name.endswith(".app.tar.gz") else file.name
        shutil.copy2(file, out / name)
        signature = file.with_name(file.name + ".sig")
        installer = kind(file.name)
        # an unsigned Mac preview cannot replace itself in place: it gets the DMG, not an update entry
        if installer and signature.is_file() and (mac_signed or not key.startswith("darwin")):
            shutil.copy2(signature, out / (name + ".sig"))
            entry = {"file": name, "signature": signature.read_text().strip()}
            entries[f"{key}-{installer}"] = entry
            if installer in ("app", "appimage", "nsis") or (installer == "deb" and key not in entries):
                entries[key] = entry
    (out / f"{label}.updater.json").write_text(json.dumps(entries, indent=2) + "\n")
    return entries


def manifest(folder: Path, version: str, repository: str, channel: str = "preview") -> dict:
    platforms = {}
    for part in sorted(folder.rglob("*.updater.json")):
        for key, entry in json.loads(part.read_text()).items():
            platforms[key] = {"signature": entry["signature"],
                              "url": f"https://github.com/{repository}/releases/download/v{version}/{entry['file']}"}
    now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
    return {"version": version, "notes": f"Freehand {version}", "pub_date": now.isoformat().replace("+00:00", "Z"),
            "freehand_update_channel": channel, "platforms": platforms}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def merge(artifacts: Path, out: Path, version: str, channel: str, mac_signed: bool, repository: str) -> None:
    """Joins every job's files into *out*: installers, update signatures, latest.json and SHA256SUMS-desktop.txt."""
    settings(version, channel, mac_signed)
    if out.exists():
        raise ValueError("Output directory must not already exist")
    out.mkdir(parents=True)
    for file in sorted(p for p in artifacts.rglob("*") if p.is_file()):
        if (out / file.name).exists():
            raise ValueError(f"Duplicate release asset: {file.name}")
        if not file.name.endswith(".updater.json") and version not in file.name and not file.name.endswith(
                (".app.tar.gz", ".app.tar.gz.sig")):
            raise ValueError(f"Asset of another version: {file.name}")
        shutil.copy2(file, out / file.name)
    feed = manifest(out, version, repository, channel)
    for part in out.glob("*.updater.json"):
        part.unlink()
    if feed["platforms"]:                               # a feed with no platform would fail every update check
        (out / "latest.json").write_text(json.dumps(feed, indent=2) + "\n")
    sums = [f"{sha256(path)}  {path.name}" for path in sorted(out.iterdir())]
    (out / "SHA256SUMS-desktop.txt").write_text("\n".join(sums) + "\n")


def publish(out: Path, version: str, channel: str, mac_signed: bool, repository: str, commit: str,
            run=subprocess.run) -> None:
    """Creates one draft release; never overwrites a release or moves a tag that points elsewhere."""
    settings(version, channel, mac_signed)
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("A full release commit is required")

    def gh(*args: str) -> str:
        return run(["gh", *args], check=True, capture_output=True, text=True).stdout

    tag = f"v{version}"
    pages = json.loads(gh("api", "--paginate", "--slurp", f"repos/{repository}/releases?per_page=100"))
    if any(release.get("tag_name") == tag for page in pages for release in page):
        raise ValueError("Release already exists; nothing overwritten")
    refs = json.loads(gh("api", f"repos/{repository}/git/matching-refs/tags/{tag}"))
    ref = next((r for r in refs if r.get("ref") == f"refs/tags/{tag}"), None)
    if ref:
        target = ref["object"]
        for _ in range(5):
            if target["type"] != "tag":
                break
            target = json.loads(gh("api", f"repos/{repository}/git/tags/{target['sha']}"))["object"]
        if target["type"] != "commit" or target["sha"] != commit:
            raise ValueError("Existing tag points to another commit")
    notes = [f"Desktop {channel} build. Verify installation and upgrades on each target before publishing."]
    if not mac_signed:
        notes.append("macOS previews are ad-hoc signed, not notarized. Install manually; no in-place Mac updates.")
    notes.append("On Windows the app runs the Freehand CLI in WSL2: run `wsl --install` once, then install Freehand "
                 "in WSL2 with the command the app shows.")
    notes.append("Users of the Electron builds (0.1.0/0.1.1) must install this release manually once.")
    files = [str(path) for path in sorted(out.iterdir())]
    gh("release", "create", tag, *files, "--repo", repository, "--draft", "--target", commit,
       "--title", f"Freehand {version}", "--notes", "\n\n".join(notes),
       *(["--prerelease"] if channel == "preview" else []))


def main(argv: list[str]) -> int:
    signed = {"true": True, "false": False}
    try:
        if argv[:1] == ["plan"] and len(argv) == 3 and argv[2] in signed:
            print("matrix=" + json.dumps(plan(argv[1], signed[argv[2]])))
        elif argv[:1] == ["settings"] and len(argv) == 4 and argv[3] in signed:
            settings(argv[1], argv[2], signed[argv[3]])
        elif argv[:1] == ["collect"] and len(argv) == 6 and argv[5] in signed:
            collect(Path(argv[1]), Path(argv[2]), argv[3], argv[4], signed[argv[5]])
        elif argv[:1] == ["merge"] and len(argv) == 7 and argv[5] in signed:
            merge(Path(argv[1]), Path(argv[2]), argv[3], argv[4], signed[argv[5]], argv[6])
        elif argv[:1] == ["publish"] and len(argv) == 7 and argv[4] in signed:
            publish(Path(argv[1]), argv[2], argv[3], signed[argv[4]], argv[5], argv[6])
        else:
            print(__doc__, file=sys.stderr)
            return 2
    except ValueError as exc:
        print(exc, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
