// A local build that is not a release: no updater, and on macOS an ad-hoc signature without hardened runtime,
// because there is no Developer ID team to sign with. Release builds (`npm run dist`) stay hardened and notarized.
const { spawnSync } = require("node:child_process");
const args = [require.resolve("@tauri-apps/cli/tauri.js"), "build", "--features", "development",
  "--config", "src-tauri/tauri.bundle.json"];
if (process.platform === "darwin") {
  args.push("--bundles", "app", "--config",
    JSON.stringify({ bundle: { macOS: { signingIdentity: "-", hardenedRuntime: false } } }));
} else {
  args.push("--no-bundle");
}
const result = spawnSync(process.execPath, [...args, ...process.argv.slice(2)], { stdio: "inherit" });
process.exit(result.status ?? 1);
