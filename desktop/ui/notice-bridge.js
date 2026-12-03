// The notice card's page hears new notices and says whether it has cards, where they are and what was clicked;
// nothing more. The shell follows the pointer itself: where no card is, the pointer passes through the window.
(function () {
  "use strict";
  if (!window.__TAURI_INTERNALS__) return;             // opened outside the app (its browser test stubs this)
  const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args || {}).catch(() => {});
  let onNotice = () => {}, onClear = () => {};
  window.freehandNotice = Object.freeze({
    onNotice: (listener) => { onNotice = listener; },
    onClear: (listener) => { onClear = listener; },
    resize: (height) => invoke("notice_resize", { height: Number(height) || 0 }),
    open: (id) => invoke("notice_open", { id: String(id || "") }),
    pointer: () => {},
    cards: (rects) => invoke("notice_cards", { rects }),
  });
  Object.defineProperty(window, "__freehandNoticeShell", { value: Object.freeze({
    notice: (note) => onNotice(note),
    clear: () => onClear(),
  }) });
})();
