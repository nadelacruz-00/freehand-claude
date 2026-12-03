# Freehand desktop

A window around `freehand web`. The Tauri shell has no agent logic: released builds include the CLI, while a
development checkout prefers its own `.venv` CLI, then an installed `freehand`. It asks for the background server
(`freehand web --background`, which starts one when there is none) and shows its page. Sessions, settings and
credentials are the ones the terminal uses (`~/.freehand`), so a session started in one can be continued in the other.

The server outlives the app: quitting the app, or closing its window, leaves running turns running, and opening it
again shows them where they are. It is found through `~/.freehand/web.json` (address and token, readable by your
account only), ends by itself after ten minutes with nothing running and no window open, and is replaced by the
next start when Freehand was updated, unless something is running in it.

```
desktop app (Tauri)  ──asks──▶  freehand web --background  ──▶  http://127.0.0.1:<port>/?token=…
        │                                   │
        └──────── shows the page ◀──────────┘   src/freehand/web/ (the same page a browser gets)
```

The app starts in **No project** when no folder was selected before. Each new session then gets a persistent
working directory under `~/.freehand/workspaces/`; reopening a session keeps its files. Select a project or
**No project** in the sidebar to switch. The selection is remembered across app restarts.

Local Markdown file links in replies open in the default application. The adjacent `⋯` or right-click menu
provides **Show in Finder**, **Open in Preview** (PDFs and images on macOS), **Download**, and **Copy path**.
These actions use the shared local server API, so they also work in `freehand web`; no new desktop bridge is needed.

## Layout

```
desktop/
  src-tauri/      the app: windows, menu, dialogs, updater, notices (Rust); tauri.conf.json; capabilities/
  core/           what the shell decides without a window (Rust, tested by `cargo test`, no GUI libraries)
  ui/             bridge.js (the page's window.freehandDesktop), the notice card and the recovery page
  build/          the source icons; src-tauri/icons/ is generated from them (`npm run icons`)
  scripts/        bundle-cli.sh (the self-contained CLI), dev-app.js, icon helpers
```

## Supported platforms

Desktop builds target **macOS (Apple Silicon and Intel)**, **Linux x64** (AppImage, deb and RPM), **Linux arm64** (deb)
and **Windows x64** (NSIS and MSI installers). The release workflow builds each one on a native runner.
The CLI and web interface support macOS and Linux, including Linux under WSL2. Native Windows CLI support: coming soon.

## Windows: the CLI runs in WSL2

The Windows app is a window on Windows around a service in WSL2: the CLI needs POSIX bash, so the installers carry no
CLI of their own. The app starts `freehand web --background` with `wsl.exe` in your default distribution. WSL2
shares `127.0.0.1` with Windows, so the window reaches the service there. Set it up once:

1. In PowerShell, run `wsl --install`, then restart Windows.
2. In WSL2, install Freehand with the command that the app shows under **Installation help**.

Sessions, settings and credentials are in `~/.freehand` in WSL2. Folders that you choose in the app, and files that
you drop on it, go to the service as WSL2 paths (`C:\Users\me` is `/mnt/c/Users/me`). A network share has no
WSL2 path. `FREEHAND_BIN`, or **Choose CLI…** in the recovery window, runs a native CLI instead.

## Install the RPM on Fedora

Download the `Freehand-VERSION-1.x86_64.rpm` asset from
[GitHub Releases](https://github.com/microsoft/FreeHand/releases) when available, replacing `VERSION` below with
that release's version. Install it with dnf so dependencies and installed files are managed by the system:

```sh
sudo dnf install ./Freehand-VERSION-1.x86_64.rpm
rpm -q freehand                          # show the installed version
sudo dnf remove freehand                 # uninstall the app
```

Launch **Freehand** from your desktop's application menu. The package includes the CLI; no separate Python or Node
installation is needed. A newer downloaded RPM can be installed with the same `dnf install ./...rpm` command.
These are standalone release assets, not a configured dnf repository. Uninstalling the package does not delete your
sessions and credentials in `~/.freehand`.

## Run from source

Needs Node 22.12 or later, stable Rust, the system's webview libraries, and `freehand` installed (`freehand --version`
works in a terminal), or this checkout's `.venv` (`uv sync`). On Debian or Ubuntu the webview libraries are:

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev
```

```bash
cd desktop
npm install
npm start          # FREEHAND_BIN=/path/to/freehand npm start   uses a particular build
npm run smoke      # loads the page, prints one JSON line about it, quits
```

`npm start` reads UI files from this checkout's `src/freehand/web/`, including when the background service is busy
and still running an older build: a local proxy in front of the service swaps in the files from disk (see
`core/src/devproxy.rs`). Reopen or reload the window after UI edits. Authentication and API requests still go to the
shared service, so running turns and terminals keep working. Packaged apps use the service's own UI;
Python/backend edits take effect when the service can restart after its running work finishes.

## Build the app

```bash
npm run app        # bundle the CLI, then build the app in desktop/target/release/ (Freehand.app on macOS); no installer
```

`npm run app` is a development build: it never checks for updates, and macOS uses an ad-hoc signature with hardened
runtime disabled, because there is no Developer ID team to sign with. Do not distribute this build as a signed
release. A reply that finishes while the app is in the background is announced by Freehand's own card in the top right
corner (`ui/notice.html`, `src-tauri/src/notice.rs`), not a system notification: macOS delivers none to a build
without an Apple team signature. A click on the card opens its session.

## Build installers

Build on the target OS/architecture so the bundled CLI matches Electron. Linux builds also need `rpmbuild` and xz:
install `rpm xz-utils` with apt on Ubuntu, or `rpm-build xz` with dnf on Fedora. The release workflow installs these
build tools on its Ubuntu x64 runner.

```bash
npm run dist       # all installers for this system, in desktop/target/release/bundle/
npx tauri build --config src-tauri/tauri.bundle.json --bundles deb    # one kind only (after npm run bundle:cli)
```

`build/icon.png` is the logo's square icon, edge to edge, for Linux and Windows. `build/icon-mac.png` is the same
icon at 824 of 1024 pixels with a soft shadow, the margin every macOS icon has: without it the Dock's icon looks
larger than its neighbours. Both are generated from `src/freehand/web/favicon.svg`;
regenerate them from the repository root with `uv run --no-project desktop/scripts/render-icons.py`, then run
`npm run icons` in `desktop/` to write the bundle icons in `src-tauri/icons/`.

Before public distribution, supply your Developer ID, notarization credentials and update signing key, and run the
explicit release workflow described below. A locally built app is not a notarized release and does not establish a
working public update feed.

## What the app adds to the page

`ui/bridge.js` runs in the window before the page and gives it a small `window.freehandDesktop`:

- `pickFolder()`: the system's folder dialog, for "Open another folder…" (in a browser that asks for a path
  instead). The folder is where the app starts next time.
- `lastFolder()` and `rememberFolder(folder)`: read and save the selected project, with `null` for **No project**.
- `onCommand(listener)`: the application menu. File has New Session (`⌘N`), Open Folder… (`⌘O`) and Go Anywhere
  (`⌘K`, the same switcher as the page); Settings… (`⌘,`) is in the app menu on macOS and in File elsewhere.
- `attention()`: called when a turn ends while the window is not in front; the Dock icon shows the count of unseen
  replies (the taskbar entry asks for attention on Windows and Linux) until the window is looked at again.
- `pathFor(file)` and `thumbnailFor(file)`: the path of a file dropped on the window (the system's drop reaches the
  shell, which hands the page the same `drop` event a browser would, with real files), and a system thumbnail of a
  document on macOS.

The page is served by the local service, so to Tauri it is a remote origin. It may call only the commands its
capability (`src-tauri/capabilities/main.json`) grants, only from `http://127.0.0.1`, and every command checks again
that it came from the page the shell opened. The notice card and the recovery page have their own, smaller sets.

On macOS the window has no title bar: its buttons sit over the sidebar and the top edge of the page drags the
window. The window's size and place are remembered. Links open in the default browser; the window never navigates
away from the local page.

## Self-contained workbench builds

Release packages include a frozen Python CLI as a resource (`freehand/`); end users do not need Python, uv,
Node or a separately installed `freehand`. `FREEHAND_BIN` still overrides it for development. Building from source
requires uv, Node, Rust and the target OS/architecture:

```sh
cd desktop
npm ci
npm run app                 # bundle CLI, then the app without an installer
npm run dist                # bundle CLI, then installers
```

`bundle:cli` uses PyInstaller and collects only package code/resources, never a user's home or credentials.
`npm run app` adds development-only flags via `scripts/dev-app.js`. `npm run dist` does not use them:
release installers keep hardened runtime and notarization enabled. Do not distribute a development build as a release.

The manual **Desktop release** workflow builds native macOS arm64/x64, Linux x64, Linux arm64 and Windows x64
artifacts. macOS releases fail closed without `MAC_CSC_LINK` (the base64 `.p12`), `MAC_CSC_KEY_PASSWORD`,
`MAC_SIGNING_IDENTITY`, `APPLE_API_KEY_CONTENT`, `APPLE_API_KEY_ID`, and `APPLE_API_ISSUER` secrets. The key is
materialized in a restricted temporary file, not printed. Update signatures need the `TAURI_SIGNING_PRIVATE_KEY`
secret (and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`) and its public key in the `TAURI_UPDATER_PUBKEY` repository variable
(`npx tauri signer generate` makes the pair); without them the installers build but no update feed is produced.
Publishing is an explicit workflow input and creates a draft GitHub release with every installer and `latest.json`.
Both desktop and PyPI releases must first pass the same [shared CI checks](../docs/releasing.md) on the selected
release commit. Check the owner/repository in `src-tauri/tauri.conf.json` (the updater endpoint) before using a fork.
Updating a macOS application requires the same signing identity.

### Release and update channels

`channel` is a workflow input, built into the installed application (`FREEHAND_UPDATE_CHANNEL`):

- **preview** (default): discovers public GitHub releases including prereleases, even when their version is plain
  `0.2.0` rather than `0.2.0-beta.1`. Discovery considers the latest 100 releases and compares Semantic Versions.
- **stable**: uses GitHub's latest stable release and excludes both GitHub prereleases and prerelease version strings.
  A stable build requires a stable version and signed, notarized Mac builds; `allow_unsigned=true` is for previews.

Neither channel installs an older or equal version. A channel is selected at build time, not inferred from the version
suffix. There is no periodic background polling or download without confirmation. The official repository is fixed
in `core/src/updates.rs` and `src-tauri/tauri.conf.json`; forks must change both before distributing installers.

### Checking and installing updates

Use **Help → Check for Updates…** in an installed release. Installed builds also check once shortly after startup;
development builds do not check.

- The updater is pinned to the selected release's `latest.json`, never GitHub's stable-only latest address, and checks
  every update archive against the minisign public key built into the app.
- Signed Mac applications update in place; an Intel build running under Rosetta moves to the Apple Silicon one.
  Ad-hoc signed Mac previews (`FREEHAND_MAC_SIGNED` is not `true`) offer the matching official DMG instead.
- Linux AppImage and deb installations and Windows installations update in place. RPM installations offer the
  matching RPM for a manual dnf upgrade; they do not switch package formats. Missing or unsupported packages link to
  the release page, never a package for another architecture.
- Downloading and restarting each require a separate confirmation. **Later** keeps the downloaded update ready for
  another check during the current app session, without another download.
- Running tasks or integrated terminals block installation. Draft saving and service shutdown must succeed first.
  An installer failure after shutdown reconnects the local service, with **Service Health & Recovery** available if
  that fails. Discovery failures are not reported as "up to date".

After an app update, a busy older background service keeps serving until its work ends: the page says so, and the
app replaces the service once it is idle, keeping drafts and the selected conversation.

No signed release is produced merely by having this configuration in the repository. Users of the Electron builds
(0.1.0/0.1.1) must install the first Tauri release manually once.

The app offers startup retry, a development CLI picker, data-folder access, and **Help → Service Health & Recovery**.
The server stores drafts/preferences independently of the HTTP port. Desktop changes also have a private local
write-ahead backup until the service acknowledges them. Service restart preserves saved conversations and drafts,
refuses to interrupt model turns, and closes integrated terminals. The recovery copy is in the app's data folder
(`com.microsoft.freehand`; the first start copies it from the Electron builds' folder); ordinary session/credential
data remains under `FREEHAND_HOME` (normally `~/.freehand`).

On Debian and Ubuntu the package is named `freehand` and replaces the Electron builds' `freehand-desktop` package;
the command is still `freehand-desktop`.

See [the workbench guide](../docs/workbench.md) for all panels and their safety/compatibility boundaries.
