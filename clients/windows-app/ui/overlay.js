"use strict";
const c = document.getElementById("c");
const line = document.getElementById("line");
let hideTimer;
window.__TAURI__.event.listen("companion", (ev) => {
  const p = ev.payload;
  clearTimeout(hideTimer);
  if (!p.visible) {
    c.classList.remove("on");
    return;
  }
  line.textContent = p.line;
  c.style.transform = `translate(${p.x}px, ${p.y}px)`;
  c.classList.add("on");
  // Nothing new for a while: fade out rather than linger over the app.
  hideTimer = setTimeout(() => c.classList.remove("on"), 6000);
});
