"use strict";
// Exercise the real page bridge (desktop/ui/bridge.js) with the shell's IPC stubbed: no window, service or model.
const assert = require("node:assert/strict");
const fs = require("node:fs"), path = require("node:path"), vm = require("node:vm");
const source = fs.readFileSync(path.join(__dirname, "..", "desktop", "ui", "bridge.js"), "utf8");

function load({ origin = "http://127.0.0.1:8123", platform = "linux", top = true } = {}) {
  const calls = [], listeners = {}, dispatched = [];
  const replies = { last_folder: () => "/project", file_thumbnail: () => "data:image/png;base64,preview",
                    read_dropped: () => new Uint8Array([104, 105]).buffer };
  class File {
    constructor(parts, name, options) {
      this.parts = parts; this.name = name; this.type = options.type;
      this.size = parts.reduce((n, part) => n + part.byteLength, 0);
    }
  }
  const body = { dispatchEvent: (event) => dispatched.push(event) };
  const window = {
    addEventListener: (type, fn) => { (listeners[type] ||= []).push(fn); },
    __TAURI_INTERNALS__: { invoke: async (command, args) => {
      calls.push([command, JSON.parse(JSON.stringify(args))]);
      return replies[command] ? replies[command](args) : undefined;
    } },
  };
  window.top = top ? window : {};
  const history = { pushState() {}, replaceState() {} };
  const location = { origin, hash: "" };
  const context = vm.createContext({ window, location, history, File, Event: class { constructor(type, init) {
    this.type = type; Object.assign(this, init); } }, Element: class {}, console,
    document: { body, elementFromPoint: () => null, querySelector: () => null },
    addEventListener: window.addEventListener, Promise, JSON, Object, String, Boolean, Uint8Array });
  context.window.document = context.document;
  vm.runInContext(`${source}(${JSON.stringify(platform)})`, context, { timeout: 1000 });
  return { desktop: window.freehandDesktop, shell: window.__freehandShell, calls, listeners, dispatched, location,
           history, replies };
}

(async () => {
  const tick = () => new Promise((resolve) => setImmediate(resolve));
  assert.equal(load({ origin: "https://elsewhere.example" }).desktop, undefined, "only Freehand's own page");
  assert.equal(load({ top: false }).desktop, undefined, "never in a frame");

  const { desktop, shell, calls, listeners, dispatched, location, history } = load({ platform: "darwin" });
  assert.equal(desktop.platform, "darwin");
  assert.ok(Object.isFrozen(desktop));
  assert.equal(await desktop.lastFolder(), "/project");
  desktop.rememberFolder(null);
  desktop.rememberFolder("/project");
  assert.deepEqual(calls.slice(-2),
    [["remember_folder", { folder: null }], ["remember_folder", { folder: "/project" }]],
    "No project must survive IPC as null, not the string 'null'");
  desktop.notify(42, null, 7, { ok: 1, dark: 0, lang: "zh-CN", extra: "dropped" });
  assert.deepEqual(calls.at(-1), ["notify", { title: "42", body: "", id: "7",
                                              look: { ok: true, dark: false, lang: "zh-CN" } }]);
  desktop.attention();
  desktop.focus();
  assert.deepEqual(calls.slice(-2).map(([name]) => name), ["attention", "focus_window"]);
  await desktop.setShortcuts({ new: "Mod+N" });
  assert.deepEqual(calls.at(-1), ["set_shortcuts", { keys: { new: "Mod+N" } }]);

  const heard = [];
  desktop.onCommand((name, value) => heard.push([name, value]));
  desktop.onCommand(() => { throw new Error("one listener failing does not stop the others"); });
  const quiet = console.error;
  console.error = () => {};
  shell.command("session", "s1");
  console.error = quiet;
  assert.deepEqual(heard, [["session", "s1"]]);

  location.hash = "#s2";
  history.pushState(null, "", "#s2");
  assert.deepEqual(calls.at(-1), ["remember_session", { hash: "#s2" }], "the page's own pushState is followed");

  // A drop on the window: the page gets its events, with files that know their paths.
  listeners.keydown.forEach((fn) => fn({ shiftKey: true }));
  shell.drag("enter", 10, 20);
  assert.equal(dispatched.at(-1).type, "dragenter");
  assert.deepEqual([...dispatched.at(-1).dataTransfer.types], ["Files"]);
  shell.drag("drop", 10, 20, [
    { path: "/data/notes.md", name: "notes.md", size: 2, read: true },
    { path: "/data/考勤统计-1.xls", name: "考勤统计-1.xls", size: 64_000, read: false },
  ]);
  await tick(); await tick();
  const drop = dispatched.at(-1);
  assert.equal(drop.type, "drop");
  assert.equal(drop.shiftKey, true, "Shift held during the drop inserts paths");
  const [text, sheet] = drop.dataTransfer.files;
  assert.equal(text.size, 2);
  assert.equal(sheet.size, 64_000, "an unread file keeps its real size");
  assert.equal(desktop.pathFor(text), "/data/notes.md");
  assert.equal(desktop.pathFor(sheet), "/data/考勤统计-1.xls");
  assert.ok(calls.some(([name, args]) => name === "read_dropped" && args.path === "/data/notes.md"));
  assert.ok(!calls.some(([name, args]) => name === "read_dropped" && args.path.endsWith(".xls")),
    "files the page attaches by path are never read");
  assert.equal(await desktop.thumbnailFor(sheet), "data:image/png;base64,preview");
  assert.deepEqual(calls.at(-1), ["file_thumbnail", { path: "/data/考勤统计-1.xls" }]);
  const before = calls.length;
  assert.equal(desktop.pathFor({ path: "/forged.xls" }), "", "a forged object has no path");
  assert.equal(await desktop.thumbnailFor({ path: "/forged.xls" }), "");
  assert.equal(calls.length, before, "and asks the shell for nothing");
  console.log("ok");
})().catch((error) => { console.error(error); process.exitCode = 1; });
