// What the page cannot do by itself, given to it as window.freehandDesktop: ask the system for a folder, hear the
// application menu, raise a hand in the Dock when a turn ends in the background, show Freehand's own notice and come
// to the front when it is clicked, and know where a dropped file is. Everything else goes through the same local API
// the browser uses. The shell runs this script in its window before the page's own; it is called with the platform
// in Node's names ("darwin", "linux", "win32").
(function (platform) {
  "use strict";
  // Only Freehand's own page, never a frame or a page the window was sent to by mistake.
  if (window.top !== window || !/^http:\/\/127\.0\.0\.1:\d+$/.test(location.origin)) return;
  const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args || {});
  const send = (command, args) => { try { invoke(command, args).catch(() => {}); } catch { /* no shell */ } };
  const listeners = [];
  const paths = new WeakMap();                         // a file dropped on the window: where it is on disk
  let shift = false;                                   // the system's drop does not say which keys were held
  for (const type of ["keydown", "keyup"]) addEventListener(type, (event) => { shift = event.shiftKey; }, true);
  addEventListener("blur", () => { shift = false; });

  const TYPES = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp",
                  svg: "image/svg+xml", pdf: "application/pdf", json: "application/json", txt: "text/plain",
                  md: "text/markdown", csv: "text/csv", html: "text/html" };
  // The page reads images and text itself; other files go by their path, so only those two are read in full.
  async function fileFor(entry) {
    const extension = String(entry.name).split(".").pop().toLowerCase();
    const parts = entry.read ? [await invoke("read_dropped", { path: entry.path })] : [];
    const file = new File(parts, entry.name, { type: entry.name.includes(".") ? TYPES[extension] || "" : "" });
    if (!entry.read) Object.defineProperty(file, "size", { value: entry.size });
    paths.set(file, entry.servicePath || entry.path);  // the path the service sees (in WSL2 on Windows)
    return file;
  }
  // The system's drop arrives at the shell, not the page: the page gets the events it listens for, with real files.
  function dispatch(type, x, y, files) {
    const target = (typeof x === "number" && document.elementFromPoint(x, y)) || document.body || document;
    const event = new Event(type, { bubbles: true, cancelable: true });
    Object.defineProperty(event, "dataTransfer", { value: Object.freeze({ types: ["Files"], files: files || [],
      items: [], dropEffect: "copy", effectAllowed: "all", getData: () => "" }) });
    Object.defineProperty(event, "shiftKey", { value: shift });
    target.dispatchEvent(event);
  }
  const shell = Object.freeze({
    command(name, value) {
      for (const listener of listeners) {
        try { listener(name, value); } catch (error) { console.error(error); }
      }
    },
    drag(kind, x, y, entries) {
      if (kind === "enter" || kind === "leave") { dispatch("drag" + kind, x, y); return; }
      if (kind !== "drop") return;
      Promise.all((entries || []).map((entry) => fileFor(entry).catch(() => null)))
        .then((files) => dispatch("drop", x, y, files.filter(Boolean)));
    },
  });
  Object.defineProperty(window, "__freehandShell", { value: shell });

  // The open session is remembered for the next start.
  const where = () => send("remember_session", { hash: location.hash });
  addEventListener("hashchange", where);
  for (const name of ["pushState", "replaceState"]) {
    const original = history[name];
    history[name] = function (...args) { const result = original.apply(this, args); where(); return result; };
  }

  // On macOS the window has no title bar: the page's top edges drag it (app.css says where, for Electron's sake).
  if (platform === "darwin") {
    const DRAG = ".drag, #head, #drawer > header";
    const NO_DRAG = "button, h1, a, input, textarea, select, [contenteditable], [role=button], dialog, .pop, "
      + "#toasts, #scrim, #splash, .resize-handle, .file-tabs";
    const draggable = (target) => target instanceof Element && target.closest(DRAG) && !target.closest(NO_DRAG)
      && !document.querySelector("dialog[open], body > .pop");
    addEventListener("mousedown", (event) => {
      if (event.button === 0 && event.detail === 1 && draggable(event.target)) send("start_dragging");
    });
    addEventListener("dblclick", (event) => { if (draggable(event.target)) send("toggle_maximize"); });
  }

  const text = (value) => String(value || "");
  window.freehandDesktop = Object.freeze({
    platform,
    pickFolder: () => invoke("pick_folder"),
    setShortcuts: (keys) => invoke("set_shortcuts", { keys }),
    saveAs: (name) => invoke("save_as", { name: String(name) }),
    restartService: () => invoke("restart_service"),
    checkUpdates: () => invoke("check_updates"),
    saveUIState: (changes) => invoke("save_ui_state", { changes }),
    ackUIState: (changes) => invoke("ack_ui_state", { changes }),
    lastFolder: () => invoke("last_folder"),
    rememberFolder: (folder) => send("remember_folder", { folder: folder === null ? null : String(folder) }),
    attention: () => send("attention"),
    focus: () => send("focus_window"),
    notify: (title, body, id, look) => send("notify", { title: text(title), body: text(body), id: text(id),
      look: { ok: Boolean(look?.ok), dark: Boolean(look?.dark), lang: text(look?.lang) } }),
    // a file dropped on the page: its path on disk ("" for one that has none, such as pasted data or a picked file)
    pathFor: (file) => paths.get(file) || "",
    thumbnailFor: async (file) => {
      const path = paths.get(file);
      if (!path) return "";
      try { return await invoke("file_thumbnail", { path }); } catch { return ""; }
    },
    onCommand: (listener) => { if (typeof listener === "function") listeners.push(listener); },
  });
})
