# Releasing Freehand

## Required checks

Both the tag-triggered PyPI release and the manually triggered desktop release call
[the shared CI workflow](../.github/workflows/ci.yml) from the selected release commit. Publishing/packaging jobs
use `needs: checks`, so a failed or cancelled check prevents publication. They do not reuse a green result from a
different commit on `main`.

The shared checks include:

- one quick gate for Python lint, JavaScript/workflow syntax, CI contracts, documentation assets and package builds;
- non-browser tests on macOS and Linux, each on Python 3.10 and 3.14;
- real-browser tests on both macOS and Linux, on Python 3.10, in three deterministic shards per OS;
  Chrome is required, so a missing browser fails rather than silently skipping the suite;
- standard-library runtime imports on Python 3.9;
- installation through `install.sh` on Linux;
- a clean desktop `npm ci`, `npm audit` (`npm_audit.py`) including build dependencies, and
  `npm run test:build-deps` to exercise the patched build libraries, plus `npm run test:updates` for offline
  release discovery, installation guards, real updater architecture selection, metadata merging and draft protection;
- a final result that rejects failed, cancelled, missing or unexpectedly skipped checks.

Release callers always run the full shared checks, even for documentation-only release commits. The light path and
cancellation of superseded ordinary CI runs do not bypass or cancel a release caller's checks. See [CI](ci.md).

Desktop packaging does not repeat the entire source test suite after the shared checks succeed. Each native build
runner still installs and audits its own dependencies, exercises the build libraries, builds the self-contained CLI,
and runs that **built executable** with `--version` in an isolated home before creating the installers.
These checks use fake model providers; they do not need model API credentials. Real-provider compatibility checks
are a separate, optional nightly workflow and are not release gates.

## Desktop build dependencies

Use Node 22.12 or later (for the Tauri CLI and the scripts) and stable Rust. On Linux the build also needs the system's
webview libraries (`libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`).

`desktop/Cargo.lock` locks the Rust crates and `desktop/package-lock.json` the Tauri CLI. `npm run test:build-deps`
checks that every file the bundler configuration names exists (embedded pages, icons, entitlements, the CLI resource).
`cargo test -p freehand-desktop-core` tests the shell's logic without a window, and `cargo check -p freehand-desktop`
compiles the app. Run them after any dependency update.

`.github/scripts/npm_audit.py` runs `npm audit` and fails on every moderate or worse advisory except those in its
`ACCEPTED` table. An exception is only for an advisory whose range covers installed code that does not contain the
flaw and that no patched release or safe override can replace. It names the reviewed package versions and an expiry
date. Remove it as soon as the dependency can be updated.

Dependabot checks npm and Cargo dependencies in `/desktop` weekly. To reproduce the dependency checks locally:

```sh
cd desktop
npm ci
python3 ../.github/scripts/npm_audit.py
npm run test:build-deps
cargo test --locked -p freehand-desktop-core
cargo check --locked -p freehand-desktop
```

## Platform targets

- CLI and web: macOS and Linux, including Linux under WSL2. Native Windows: **coming soon**.
- Desktop: macOS Apple Silicon/Intel, Linux x64 and arm64, and Windows x64; the release matrix uses native macOS
  runners, Ubuntu 24.04 (x64 and arm64) and Windows Server 2025. Linux outputs are AppImage and deb on x64 and deb on
  arm64; Windows outputs are NSIS and MSI installers. The Windows build is a preview until the CLI supports native
  Windows. Other Linux distributions and WSL2 desktop GUI builds are not covered by this matrix.

A configured workflow is not evidence that a signed installer has shipped. See
[desktop/README.md](../desktop/README.md) for signing, notarization and update-feed requirements.

## Before publishing

1. Confirm the applicable Microsoft open-source, security, third-party and branding approvals with the maintainers.
2. Review the release diff, update the changelog and keep CLI/runtime/desktop release versions aligned.
3. In repository settings, configure the PyPI trusted publisher for `release.yml` and the `pypi` environment;
   restrict release-tag creation and configure any required environment reviewers. These settings are not created
   by the workflow files.
4. For PyPI, push the matching `vX.Y.Z` tag only when publication is intended. The workflow re-runs the shared
   checks, verifies the tag against the package version, builds and publishes.
5. For desktop, select the intended release ref in **Desktop release (explicit)** and choose `channel=preview`
   (the default, includes GitHub prereleases) or `stable`. Leave `publish` false for an artifact-only build.
   macOS normally requires signing and notarization credentials. The explicit `allow_unsigned=true` exception is
   permitted only for previews; those Mac apps offer manual downloads, not automatic installation. Stable builds
   require a stable version and signed/notarized Mac artifacts. All builds require matching CLI/desktop versions.
6. With `publish=true`, the native builders still never upload anything. Only after CI and all platforms succeed does
   one publishing job merge their files, then create a draft for the selected commit. It joins every platform's update
   entry (both Mac architectures, Linux AppImage and deb, Windows NSIS and MSI) into one `latest.json`, keeps the RPM,
   arm64 deb and DMGs as downloads, and includes `SHA256SUMS-desktop.txt`. The draft's prerelease flag matches the
   chosen channel. No public release is overwritten.
   An existing draft is also refused: after investigating a partial upload, remove only that draft explicitly before
   retrying. An existing tag must resolve to the selected commit; never move a published tag to retry a build.
7. On clean target machines, verify installation, sign-in, a small task, interrupt/resume and uninstall. Before making
   the draft public, verify the signatures/notarization and perform the desktop update acceptance tests below.
   For RPM, use a clean Fedora x86_64 machine to install with dnf, query the installed version with
   `rpm -q freehand`, launch from the application menu, upgrade and remove with dnf (see the
   [RPM instructions](../desktop/README.md#install-the-rpm-on-fedora)).

Do not treat local partial test results or dependency-audit success as a substitute for the complete release checks.

## Desktop update acceptance

The official feed is `microsoft/FreeHand` GitHub releases. The application stores its update channel explicitly;
plain numeric preview versions are not treated as stable automatically. Release discovery uses only public metadata
and never needs the user's GitHub or model credentials. After selecting a newer version, the native updater is pinned
to that release's `latest.json`. Every update archive is checked against the minisign public key built into the app,
and native macOS signature verification remains enabled.

Before advertising automatic updates, test two consecutive signed builds with the same Developer ID identity:

1. Install the older build on clean Apple Silicon and Intel Macs; repeat Intel-to-Apple-Silicon selection under Rosetta.
   Check a preview release with a numeric version, and check that a stable client does not select a prerelease.
2. Download, choose **Later**, then check again. Confirm it offers installation without redownloading. Restart the app
   and confirm that a new check downloads and verifies the update again, and still asks before installing.
3. Try with a running turn and with an integrated terminal. Both must block installation; drafts must survive the
   eventual restart. Refused shutdowns, offline checks, damaged downloads and signature mismatches must not quit
   the app.
4. Install and confirm the new app **and bundled CLI** versions, service restart, and retained sessions/settings/drafts.
   Repeat on Linux x64 for AppImage and deb, and on Windows x64 for the NSIS installer, including
   package-manager permission failure and service recovery.
   RPM clients should offer the matching RPM download for a manual dnf upgrade, not an AppImage or deb.
5. For an unsigned preview, confirm the button opens the correct architecture's official installer instead of native
   installation. Clearly label the manual-install requirement in the release notes.

The published 0.1.0/0.1.1 Electron clients require a one-time manual installation of the first Tauri release.
Repository code and offline tests cannot retroactively repair those binaries or prove a signed end-to-end upgrade.
