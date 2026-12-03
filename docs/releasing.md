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
- a clean desktop `npm ci`, `npm audit --audit-level=moderate` including build dependencies, and
  `npm run test:build-deps` to exercise the patched build libraries;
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

Dependabot checks npm and Cargo dependencies in `/desktop` weekly. To reproduce the dependency checks locally:

```sh
cd desktop
npm ci
npm audit --audit-level=moderate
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
5. For desktop, select the intended release ref in **Desktop release (explicit)**. Leave `publish` false for an
   artifact-only build; macOS builds always require signing and notarization credentials so unsigned macOS
   installers are not produced. Publishing also requires matching CLI/desktop versions and creates a draft GitHub
   release, not an automatic public announcement.
6. On clean target machines, verify installation, sign-in, a small task, interrupt/resume and uninstall. For desktop
   releases, also verify signatures/notarization and the update path before making installers public.

Do not treat local partial test results or dependency-audit success as a substitute for the complete release checks.
