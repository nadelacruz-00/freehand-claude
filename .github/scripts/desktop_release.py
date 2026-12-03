"""Collect the desktop installers of one release job, and join every job's updater entries into latest.json.

    desktop_release.py collect BUNDLE_DIR OUT_DIR LABEL UPDATER_KEY
    desktop_release.py manifest DIR VERSION REPOSITORY
"""
from __future__ import annotations

import datetime
import json
import shutil
import sys
from pathlib import Path

INSTALLERS = (".dmg", ".deb", ".AppImage", ".msi", "-setup.exe", ".app.tar.gz")


def kind(name: str) -> str | None:
    for suffix, installer in ((".app.tar.gz", "app"), (".AppImage", "appimage"), (".deb", "deb"),
                              ("-setup.exe", "nsis"), (".msi", "msi"), (".dmg", None)):
        if name.endswith(suffix):
            return installer
    return None


def collect(bundle: Path, out: Path, label: str, key: str) -> dict:
    """Copies installers (and their update signatures) to *out*; returns this job's updater entries."""
    out.mkdir(parents=True, exist_ok=True)
    entries: dict[str, dict[str, str]] = {}
    for file in sorted(p for p in bundle.rglob("*") if p.is_file() and p.name.endswith(INSTALLERS)):
        # both macOS jobs name their update archive Freehand.app.tar.gz: one release needs them apart
        name = f"Freehand_{label}.app.tar.gz" if file.name.endswith(".app.tar.gz") else file.name
        shutil.copy2(file, out / name)
        signature = file.with_name(file.name + ".sig")
        installer = kind(file.name)
        if installer and signature.is_file():
            shutil.copy2(signature, out / (name + ".sig"))
            entry = {"file": name, "signature": signature.read_text().strip()}
            entries[f"{key}-{installer}"] = entry
            if installer in ("app", "appimage", "nsis") or (installer == "deb" and key not in entries):
                entries[key] = entry
    (out / f"{label}.updater.json").write_text(json.dumps(entries, indent=2) + "\n")
    return entries


def manifest(folder: Path, version: str, repository: str) -> dict:
    platforms = {}
    for part in sorted(folder.rglob("*.updater.json")):
        for key, entry in json.loads(part.read_text()).items():
            platforms[key] = {"signature": entry["signature"],
                              "url": f"https://github.com/{repository}/releases/download/v{version}/{entry['file']}"}
    now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
    return {"version": version, "notes": f"Freehand {version}", "pub_date": now.isoformat().replace("+00:00", "Z"),
            "platforms": platforms}


def main(argv: list[str]) -> int:
    if argv[:1] == ["collect"] and len(argv) == 5:
        collect(Path(argv[1]), Path(argv[2]), argv[3], argv[4])
    elif argv[:1] == ["manifest"] and len(argv) == 4:
        data = manifest(Path(argv[1]), argv[2], argv[3])
        if data["platforms"]:                           # a feed with no platform would fail every update check
            (Path(argv[1]) / "latest.json").write_text(json.dumps(data, indent=2) + "\n")
    else:
        print(__doc__, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
