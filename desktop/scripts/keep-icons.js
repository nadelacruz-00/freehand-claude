// `tauri icon` writes every platform's icons: keep those the desktop bundles use, with the Dock's own margin on macOS.
const fs = require("node:fs");
const path = require("node:path");
const icons = path.join(__dirname, "..", "src-tauri", "icons"), mac = path.join(__dirname, "..", ".icons-mac");
fs.copyFileSync(path.join(mac, "icon.icns"), path.join(icons, "icon.icns"));
fs.rmSync(mac, { recursive: true, force: true });
for (const name of fs.readdirSync(icons)) {
  if (!["32x32.png", "64x64.png", "128x128.png", "128x128@2x.png", "icon.png", "icon.icns", "icon.ico"].includes(name))
    fs.rmSync(path.join(icons, name), { recursive: true, force: true });
}
