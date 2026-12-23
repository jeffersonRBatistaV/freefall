// The panel while a task works in another app: the step under way, and Stop.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const at = (id) => document.getElementById(id);
let count = 0;

function show() { at("bar-count").textContent = count === 0 ? "" : count === 1 ? t("oneStep") : t("nSteps", { n: count }); }

listen("agent", ({ payload: e }) => {
  LANG = localStorage.getItem("lang") || "en";
  if (e.kind === "planned") { count++; at("bar-now").textContent = inWords(e.line); show(); }
  if ((e.kind === "task" && e.state !== "active") || e.kind === "stopped" || e.kind === "ended") count = 0;
});
// About to show. In Drive the real mouse is the task's, and passes through
// the bar: there is no button to press, so the keys are named instead.
listen("bar", ({ payload: driving }) => {
  LANG = localStorage.getItem("lang") || "en";
  document.documentElement.lang = LANG;
  if (!count) at("bar-now").textContent = t("thinking");
  show();
  at("bar-stop").textContent = t("stop");
  at("bar-stop").hidden = driving;
  at("bar-esc").textContent = t("escTwice");
  at("bar-esc").hidden = !driving;
  at("bar-open").title = driving ? "" : t("openPanel");
});
at("bar-stop").addEventListener("click", () => invoke("stop").catch(() => {}));
at("bar-open").addEventListener("click", () => invoke("open_panel").catch(() => {}));
