// The panel while a task works in another app: the step under way, and Stop.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const at = (id) => document.getElementById(id);
let count = 0;

// The panel notes when the order was given; it ticks here while in sight.
setInterval(() => {
  if (document.hidden) return;
  const s = Math.max(0, Math.floor((Date.now() - Number(localStorage.getItem("since"))) / 1000));
  at("bar-time").textContent = `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}, 500);

const told = new Set();
function show() { at("bar-count").textContent = count === 0 ? "" : count === 1 ? t("oneStep") : t("nSteps", { n: count }); }

// A send about to go: a few seconds to cancel it.
let asked = null, asking;
function unask() { asked = null; clearInterval(asking); at("bar-ask").hidden = true; }
function ask(e) {
  unask();
  asked = e.id;
  let left = Math.ceil(e.countdown_s);
  const tick = () => { at("bar-what").textContent = t("goesIn", { what: aboutTo(e.summary), n: Math.max(0, left--) }); };
  at("bar-no").textContent = t("cancel");
  at("bar-yes").textContent = t("now");
  at("bar-ask").hidden = false;
  tick();
  asking = setInterval(tick, 1000);
}
const reply = (approved) => { if (asked) invoke("confirm", { id: asked, approved }).catch(() => {}); unask(); };
at("bar-no").addEventListener("click", () => reply(false));
at("bar-yes").addEventListener("click", () => reply(true));
listen("answered", ({ payload: id }) => { if (id === asked) unask(); });

listen("agent", ({ payload: e }) => {
  LANG = localStorage.getItem("lang") || "en";
  if (e.kind === "confirm" && e.auto) ask(e);
  if (e.kind === "planned") { if (!told.has(e.cmd_id)) count++; told.add(e.cmd_id); at("bar-now").textContent = inWords(e.line); show(); }
  if ((e.kind === "task" && e.state !== "active") || e.kind === "stopped" || e.kind === "ended") { count = 0; told.clear(); unask(); }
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
