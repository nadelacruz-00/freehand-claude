// The bundler's inputs exist where the configuration says: a renamed file must not silently drop out of a release.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const desktop = path.resolve(__dirname, "..", "desktop"), tauri = path.join(desktop, "src-tauri");
const read = (file) => JSON.parse(fs.readFileSync(file, "utf8"));
const conf = read(path.join(tauri, "tauri.conf.json")), bundle = read(path.join(tauri, "tauri.bundle.json"));
const pkg = read(path.join(desktop, "package.json"));

assert.equal(path.resolve(tauri, conf.version), path.join(desktop, "package.json"));
const ui = path.resolve(tauri, conf.build.frontendDist);
for (const name of ["notice.html", "notice-bridge.js", "notice-sound.js", "recovery.html", "bridge.js", "icon.png"]) {
  assert.ok(fs.statSync(path.join(ui, name)).isFile(), `Missing UI file: ${name}`);
}
assert.deepEqual(fs.readdirSync(ui).sort(), ["bridge.js", "icon.png", "notice-bridge.js", "notice-sound.js",
  "notice.html", "recovery.html"], "everything in ui/ is embedded in the app");
for (const icon of conf.bundle.icon) assert.ok(fs.statSync(path.join(tauri, icon)).isFile(), `Missing icon: ${icon}`);
assert.ok(fs.statSync(path.resolve(tauri, conf.bundle.macOS.entitlements)).isFile());
assert.deepEqual(Object.values(bundle.bundle.resources), ["freehand/"]);
assert.equal(Object.keys(bundle.bundle.resources)[0], "../runtime/freehand/");
assert.equal(conf.bundle.targets, "all", "each release job names its own installers");
const cli = require(path.join(desktop, "node_modules", "@tauri-apps", "cli", "package.json"));
assert.equal(cli.version.split(".")[0], "2");
assert.equal(pkg.devDependencies["@tauri-apps/cli"].replace(/^\^/, "").split(".")[0], "2");
const cargo = fs.readFileSync(path.join(tauri, "Cargo.toml"), "utf8");
assert.match(cargo, new RegExp(`\\r?\\nversion = "${pkg.version.replace(/\./g, "\\.")}"\\r?\\n`));
console.log("Desktop build dependency contracts passed.");
