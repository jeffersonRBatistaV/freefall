// The Freefall panel: talks to the Rust side with invoke and listens to its
// events ("agent": the session, "brain": the brain's status, "talk": push to
// talk, "notice": a one-line problem).
"use strict";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const REMOTE = window.REMOTE || null; // the same panel in a browser of this network (remote.js)

const PRESETS = {
  openai: { name: "OpenAI", note: "gpt-6-luna", provider: "openai:gpt-6-luna", decider: "openai:gpt-6-luna", stt: "openai:gpt-4o-mini-transcribe" },
  anthropic: { name: "Anthropic", note: "Claude Haiku 5.5", provider: "anthropic:claude-haiku-5-5", decider: "", stt: "" },
  gemini: { name: "Google Gemini", note: "Gemini 3.1 Flash Lite", provider: "gemini:gemini-3.1-flash-lite", decider: "gemini:gemini-decision-2", stt: "gemini:gemini-3.1-flash-lite" },
  openrouter: { name: "OpenRouter", note: "Claude Haiku 5.5", provider: "openrouter:anthropic/claude-haiku-5.5", decider: "", stt: "" },
  // deepseek-flash reads images; deepseek-v4-pro is text only and cannot plan from the screen.
  deepseek: { name: "DeepSeek", note: "DeepSeek Flash", provider: "deepseek:deepseek-flash", decider: "", stt: "deepseek:asr" },
};
// The brain's vendors and the key each reads (as in freefall_windows::app::key_env).
const KEY_OF = {
  openai: "OPENAI_API_KEY", "openai-responses": "OPENAI_API_KEY", "openai-realtime": "OPENAI_API_KEY", realtime: "OPENAI_API_KEY",
  anthropic: "ANTHROPIC_API_KEY", claude: "ANTHROPIC_API_KEY",
  gemini: "GEMINI_API_KEY", google: "GEMINI_API_KEY", "gemini-live": "GEMINI_API_KEY", "gemini-computer-use": "GEMINI_API_KEY",
  openrouter: "OPENROUTER_API_KEY", deepseek: "DEEPSEEK_API_KEY", vercel: "AI_GATEWAY_API_KEY",
  "openai-compatible": "OPENAI_COMPATIBLE_API_KEY", ollama: "OLLAMA_API_KEY", groq: "GROQ_API_KEY", deepgram: "DEEPGRAM_API_KEY",
};
// Vendors that run with no key: local servers, the Codex sign-in, the demo.
const NO_KEY = ["ollama", "lmstudio", "vllm", "openai-compatible", "chatgpt", "codex", "fake"];
const VENDORS = [...Object.keys(KEY_OF), "lmstudio", "vllm", "chatgpt", "codex"].filter((v) => !["groq", "deepgram", "realtime", "openai-realtime", "gemini-live"].includes(v));

let snap = null;          // settings and which keys are saved
let brain = { state: "idle", message: "" };
let steps = null;         // the <ol> of the running task
let running = false;      // a task of the brain's is under way
let opened = false;       // the user opened the panel from the bar: it stays
let stepItems = {};       // cmd_id -> <li>
let talking = false;
let handsFree = false;    // the microphone stays open between requests
let live = "off";         // Live mode: "off", "starting" or "on"

// ---------- helpers ----------

function vendor(spec) { return (spec || "").split(":")[0]; }
function neededKeys(s) {
  const out = [];
  for (const spec of [s.provider, s.decider, s.stt]) {
    const k = KEY_OF[vendor(spec)];
    if (k && !out.includes(k)) out.push(k);
  }
  return out;
}
function el(tag, attrs = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") e.className = v;
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (v !== false && v != null) e.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat()) if (c != null) e.append(c.nodeType ? c : document.createTextNode(c));
  return e;
}
let noticeTimer;
function notice(text) {
  const n = $("notice");
  n.textContent = text;
  n.classList.remove("hidden");
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => n.classList.add("hidden"), 6000);
}
async function call(cmd, args) {
  try { return await invoke(cmd, args); } catch (e) { notice(String(e)); throw e; }
}

// ---------- status ----------

function renderStatus() {
  $("dot").className = "dot " + brain.state;
  $("status-text").textContent = { starting: t("brainStarting"), error: t("brainError") }[brain.state] || t("noSession");
  $("status").title = brain.message || "";
  // All well needs no words; the model in use shows on the settings button.
  $("status").hidden = brain.state === "ready";
  if (snap) $("open-settings").title = `${t("settings")} (${snap.settings.provider})`;
}

// ---------- the main view ----------

const NOTES = { "dry-run": "noteDryrun", background: "noteBackground", drive: "noteDrive", guide: "noteGuide" };

const MODE_NAMES = { "dry-run": "dryrun", background: "background", drive: "drive", guide: "guide" };

function renderMain() {
  const s = snap.settings;
  for (const b of document.querySelectorAll(".modes button")) {
    b.setAttribute("aria-checked", String(b.dataset.mode === s.mode));
    b.disabled = b.dataset.mode === "drive" && !s.drive_allowed;
  }
  $("drive-note").textContent = t(s.drive_allowed ? "noteDrive" : "driveOff");
  $("scope-mode").textContent = t(MODE_NAMES[s.mode] || "dryrun");
  $("scope-app").textContent = s.mode === "background" && s.any_app !== false ? t("anyApp") : s.private_app ? appName(s.private_app) : t("wholeScreen");
  $("scope").classList.toggle("driving", s.mode === "drive");
  $("scope").title = t(NOTES[s.mode] || "noteDryrun");
  $("hint").textContent = s.stt ? t("hint", { key: s.shortcut.replace("Control", "Ctrl") }) : t("hintNoVoice");
  $("talk").disabled = !s.stt || handsFree || live !== "off";
  $("hands").disabled = !s.stt || live !== "off";
  $("live").classList.toggle("hidden", !!REMOTE || !s.live_provider);
}

// Send while there is something to send; Stop, in the same place, while a
// task runs (both when the user writes to a task under way).
function renderGo() {
  const on = busy();
  $("stop").classList.toggle("hidden", !on);
  $("send").classList.toggle("hidden", on && !$("text").value.trim());
}

// Menus: one at a time; a click elsewhere or Escape closes them.
const MENUS = { scope: "scope-menu", "chat-open": "chat-menu" };
function menu(button, on) {
  for (const [b, m] of Object.entries(MENUS)) {
    const show = b === button && on;
    $(m).hidden = !show;
    $(b).setAttribute("aria-expanded", String(show));
  }
  if (!on) { wantedMode = null; document.querySelector(".target").classList.remove("wanted"); }
}
function wireMenus() {
  for (const [b, m] of Object.entries(MENUS)) {
    $(b).addEventListener("click", () => { menu(b, $(m).hidden); if (!$(m).hidden && b === "scope") refreshApps(); });
  }
  document.addEventListener("pointerdown", (e) => {
    if (!e.target.closest(".pop, #scope, #chat-open")) menu(null, false);
  });
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    const open = Object.keys(MENUS).find((b) => !$(MENUS[b]).hidden);
    if (open) { menu(null, false); $(open).focus(); }
  });
}

async function refreshApps() {
  const pick = $("app-pick");
  const apps = await call("list_apps").catch(() => []);
  const s = snap.settings;
  pick.innerHTML = "";
  const back = s.mode === "background";
  pick.append(el("option", { value: back ? "*" : "" }, t(back ? "anyApp" : "wholeScreen")));
  const names = apps.map((a) => a.name);
  if (s.private_app && !names.includes(s.private_app)) apps.unshift({ name: s.private_app, title: "" });
  for (const a of apps) {
    const label = a.title ? `${appName(a.name)}: ${a.title.slice(0, 40)}` : appName(a.name);
    pick.append(el("option", { value: a.name }, label));
  }
  pick.value = back && s.any_app !== false ? "*" : s.private_app || (back ? "*" : "");
  renderMoreApps(apps);
}

// The other apps a task may move to, when it is limited to the ones picked.
function renderMoreApps(apps) {
  const s = snap.settings;
  const more = s.more_apps || [];
  const box = $("more-apps");
  box.hidden = !s.private_app || (s.mode === "background" && s.any_app !== false) || !(s.mode === "background" || s.private_only);
  const title = () => {
    const n = (s.more_apps || []).filter((a) => a !== s.private_app).length;
    $("more-apps-title").textContent = n ? t("moreAppsN", { n }) : t("moreApps");
  };
  title();
  if (!apps) return;
  const names = [...new Set([...apps.map((a) => a.name), ...more])].filter((n) => n !== s.private_app);
  $("more-apps-list").replaceChildren(...names.map((name) => {
    const tick = el("input", { type: "checkbox", checked: more.includes(name) });
    tick.addEventListener("change", async () => {
      const on = [...$("more-apps-list").querySelectorAll("input")].flatMap((c, i) => (c.checked ? [names[i]] : []));
      if (on.length > 7) { tick.checked = false; notice(t("moreAppsMax")); return; }
      try {
        await call("set_mode", { mode: s.mode, privateApp: s.private_app, privateOnly: s.private_only || false, moreApps: on });
        s.more_apps = on;
      } catch (e) { tick.checked = !tick.checked; notice(String(e)); }
      title();
    });
    const title = apps.find((a) => a.name === name)?.title;
    return el("label", { class: "check" }, tick, el("span", {}, appName(name), title ? el("small", {}, title.slice(0, 60)) : null));
  }));
}

let wantedMode = null; // Background, chosen before its app
async function setMode(mode, app) {
  const s = snap.settings;
  // Coming to Background: as it was there; leaving it, the whole screen.
  if (mode !== s.mode) app = mode === "background" ? (s.any_app !== false || !s.private_app ? "*" : s.private_app) : s.private_only ? s.private_app : app === "*" ? "" : app;
  wantedMode = null;
  document.querySelector(".target").classList.remove("wanted");
  await call("set_mode", { mode, privateApp: app, privateOnly: s.private_only || false });
  s.mode = mode;
  if (mode === "background") s.any_app = app === "*";
  if (app !== "*") s.private_app = app;
  renderMain();
  refreshApps();
}

// ---------- the feed ----------

function feed(node) {
  $("empty")?.remove();
  $("feed").append(node);
  node.scrollIntoView({ block: "end" });
  return node;
}
function newTask(text) {
  const fresh = !busy();
  feed(el("div", { class: "request" }, text));
  if (fresh) stepItems = {}; // said mid-task: the steps under way go on
  newLog();
}
// One line says what is being done now; the steps are behind it.
function newLog() {
  closeLog("");
  steps = el("ol", { class: "steps" });
  feed(el("details", { class: "log live" },
    el("summary", {}, el("span", { class: "now" }, t("thinking")), el("span", { class: "count" }), el("span", { class: "tokens" }), el("span", { class: "time", title: t("timeHelp") })), steps));
  startClock();
  spent = { in: 0, out: 0, silent: 0 };
  renderGo();
}
const logOf = (list) => list?.closest(".log");
function now(text) {
  const line = logOf(steps)?.querySelector(".now");
  if (line) line.textContent = text;
}
function countSteps() {
  const n = steps.children.length;
  logOf(steps).querySelector(".count").textContent = n === 1 ? t("oneStep") : t("nSteps", { n });
}
// What the task under way has used, all its model calls together.
let spent = { in: 0, out: 0, silent: 0 };
const amount = (n) => new Intl.NumberFormat(LANG, { notation: n < 10000 ? "standard" : "compact", maximumFractionDigits: 1 }).format(n);
function showTokens(detail) {
  let u;
  try { u = JSON.parse(detail); } catch { return; }
  for (const k of ["in", "out", "silent"]) spent[k] += u[k] || 0;
  const at = logOf(steps)?.querySelector(".tokens");
  if (!at) return;
  const all = spent.in + spent.out;
  at.textContent = all ? t("tokens", { n: amount(all) }) : "";
  at.title = all ? t("tokensInOut", { a: amount(spent.in), b: amount(spent.out) }) : "";
}
// The task ended: `how` is "good", "bad" or "" (nothing to say).
// From the order until it is done, waiting for an answer included.
let since = 0, clock;
const lasted = (ms) => {
  const s = Math.floor(ms / 1000), two = (n) => String(n).padStart(2, "0");
  return s < 3600 ? `${Math.floor(s / 60)}:${two(s % 60)}` : `${Math.floor(s / 3600)}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}`;
};
function tick() {
  const at = logOf(steps)?.querySelector(".time");
  if (at) at.textContent = lasted(Date.now() - since);
}
function startClock() {
  since = Date.now();
  localStorage.setItem("since", since); // for the bar
  clearInterval(clock);
  clock = setInterval(tick, 1000);
  tick();
}

function closeLog(how, text) {
  tick();
  clearInterval(clock);
  const log = logOf(steps);
  if (log) {
    log.classList.remove("live");
    if (how) log.classList.add(how);
    if (text) log.querySelector(".now").textContent = text;
    // Only an answer, no step: the answer says it all.
    if (!steps.children.length && how !== "bad" && !log.querySelector(".tokens").textContent) log.remove();
  }
  // Only the last one can be marked: that is the one kept last.
  for (const b of document.querySelectorAll(".wrong, .goon")) b.remove();
  if (log && how === "bad") {
    const b = el("button", { type: "button", class: "btn goon" }, t("goOn"));
    b.addEventListener("click", () => {
      b.remove();
      if (REMOTE) { $("text").value = t("goOnText"); sendText(); return; }
      newTask(t("goOn"));
      waitForAnswer();
      invoke("go_on", { text: t("goOnText") }).catch(() => finish(""));
    });
    log.after(b);
  }
  if (log && how === "good" && !REMOTE) {
    const b = el("button", { type: "button", class: "wrong" }, t("wasWrong"));
    b.addEventListener("click", () => invoke("task_wrong", { wrong: true }).then(() => b.replaceWith(el("p", { class: "wrong" }, t("wrongNoted")))).catch(() => {}));
    log.after(b);
  }
  steps = null;
}
// A background task works in another app: the panel gives way to the bar,
// unless the user is in the middle of something here. (Drive: main.rs.)
function shrink() {
  if (snap.settings.mode !== "background" || opened || document.querySelector(".ask, .pop:not([hidden])")) return;
  if ($("text").value.trim() || !$("sheet-view").classList.contains("hidden")) return;
  invoke("shrink").catch(() => {});
}
function finish(how, text) {
  running = false;
  opened = false;
  clearTimeout(waitTimer);
  // What the task still asked for is moot.
  for (const c of document.querySelectorAll('.ask:not([data-ask="consent_needed"])')) c.remove();
  closeLog(how, text);
  renderGo();
}

// What the user is saying, as understood so far.
let hearing = null;
function heard(text, last) {
  hearing ??= feed(el("div", { class: "request hearing" }));
  hearing.textContent = last ? text : `${text}…`;
  hearing.scrollIntoView({ block: "end" });
  if (last) { sending?.remove(); hearing.classList.remove("hearing"); hearing = null; if (!steps && live === "off") newLog(); saveFeed(); }
}
let sending = null; // the Transcribing line, until the words are known
function notHeard() { sending?.remove(); hearing?.remove(); hearing = null; }
function label(text) { return feed(el("div", { class: "label" }, text)); }

function speak(text) {
  if (REMOTE || !snap.settings.speak_replies || !window.speechSynthesis) return;
  const u = new SpeechSynthesisUtterance(text);
  u.lang = LANG === "es" ? "es-ES" : "en-US";
  speechSynthesis.cancel();
  // Hands-free must not take Freefall's own voice for a request.
  call("speaking", { on: true }).catch(() => {});
  u.onend = u.onerror = () => { if (!speechSynthesis.pending) call("speaking", { on: false }).catch(() => {}); };
  speechSynthesis.speak(u);
}

// `offer`: a box to tick with the answer ("always allow this").
function askCard(id, title, body, yes, no, onAnswer, seconds, offer, goes) {
  const card = el("div", { class: "ask", role: "alertdialog", "data-ask": id });
  const answer = (ok) => { card.remove(); clearInterval(timer); onAnswer(ok, tick0.checked); };
  const tick0 = el("input", { type: "checkbox" });
  const yesBtn = el("button", { class: "btn primary", onclick: () => answer(true) }, yes);
  const noBtn = el("button", { class: "btn", onclick: () => answer(false) }, no);
  card.append(el("p", {}, el("strong", {}, title), " ", body),
    offer ? el("label", { class: "check" }, tick0, el("span", {}, offer)) : "", el("div", { class: "row" }, noBtn, yesBtn));
  let left = Math.floor(seconds || 0);
  let timer;
  if (left > 0) {
    const tick = () => { (goes ? yesBtn : noBtn).textContent = `${goes ? yes : no} (${left})`; if (left-- <= 0) { card.remove(); clearInterval(timer); } };
    tick();
    timer = setInterval(tick, 1000);
  }
  feed(card);
  yesBtn.focus();
}

// Something was learned from a task or from what the user said: one line, with Undo.
function showLearned(detail) {
  let l;
  try { l = JSON.parse(detail); } catch { return; }
  const say = { skill: "learnedSkill", better: "learnedBetter", preference: "learnedPreference" }[l.kind];
  if (!say) return;
  feed(el("div", { class: "learned" }, el("span", {}, t(say, { name: l.name })),
    el("button", { type: "button", "data-learned": l.kind, "data-id": l.id }, t("undo"))));
  saveFeed();
}

// Files put in order by the task that just ended: how many, with Undo.
// Looking in a folder and moving files happen without the screen: a step too.
function filesStep(detail) {
  let d;
  try { d = JSON.parse(detail); } catch { return; }
  if (!steps) newLog();
  now(inWords(d.line));
  steps.append(el("li", {}, el("b", {}, inWords(d.line)), el("span", { class: d.ok ? "" : "bad" }, d.ok ? "✓" : "✗"), el("code", {}, d.line)));
  countSteps();
}
function showMoved(detail) {
  let m;
  try { m = JSON.parse(detail); } catch { return; }
  // Told after every batch, so a stopped task can be undone too: one line.
  document.querySelector(`[data-moved="${CSS.escape(m.id)}"]`)?.closest(".learned")?.remove();
  feed(el("div", { class: "learned" }, el("span", {}, m.n === 1 ? t("movedOne") : t("moved", { n: m.n })),
    el("button", { type: "button", "data-moved": m.id }, t("undo"))));
  saveFeed();
}

// A request that gets no answer at all says so, instead of sitting there.
const NO_ANSWER_MS = 45000;
let waitTimer = null;
function waitForAnswer() {
  clearTimeout(waitTimer);
  waitTimer = setTimeout(() => feed(el("div", { class: "error" }, t("noAnswer"))), NO_ANSWER_MS);
}

function onAgent(e) {
  if (!["log", "connected"].includes(e.kind)) clearTimeout(waitTimer);
  handleAgent(e);
  if (!["log", "connected", "label"].includes(e.kind)) saveFeed();
}

function handleAgent(e) {
  switch (e.kind) {
    case "connected": break;
    case "consent_needed":
      askCard("consent_needed", t("consentTitle"), t("consentBody", { whom: e.recipients.length ? e.recipients.join(", ") : t("consentLocal") }),
        t("accept"), t("decline"), (ok) => call("consent", { yes: ok }));
      break;
    case "ready": break;
    case "label":
      if (e.label === "Thinking") now(t("thinking"));
      if (e.label === "Learned") showLearned(e.detail);
      if (e.label === "Sorting files") now(t("sorting"));
      if (e.label === "Files moved") showMoved(e.detail);
      if (e.label === "Sorting files" && e.detail) filesStep(e.detail);
      if (e.label === "Summary" && e.detail) { feed(el("div", { class: "reply" }, e.detail)); speak(e.detail); }
      if (e.label === "Tokens") { showTokens(e.detail); saveFeed(); }
      // A whole file takes the model a while, and is no step of the client's.
      if (e.label.startsWith("Writing ")) { if (steps) now(t("writing", { name: e.label.slice(8) })); else label(t("writing", { name: e.label.slice(8) })); }
      break;
    case "heard":
      heard(e.text, e.last);
      break;
    case "say":
      if (live === "on") closeLog(""); // Live has no task end: its answer closes the steps
      feed(el("div", { class: "reply" }, e.text));
      speak(e.text);
      break;
    case "draw":
      if (e.drawing.shape === "answer") { feed(el("div", { class: "reply" }, e.drawing.text)); speak(e.drawing.text); }
      break;
    case "planned": {
      if (!steps) newLog();
      now(inWords(e.line));
      // A line is told again once its place on the screen is known.
      const told = stepItems[e.cmd_id];
      if (told?.isConnected && told.parentNode === steps) {
        told.replaceChildren(el("b", {}, inWords(e.line)), told.querySelector("span"), el("code", {}, e.line));
        break;
      }
      const li = el("li", {}, el("b", {}, inWords(e.line)), el("span", {}, "…"), el("code", {}, e.line));
      stepItems[e.cmd_id] = li;
      steps.append(li);
      countSteps();
      shrink();
      break;
    }
    case "result": {
      const li = stepItems[e.cmd_id];
      if (!li) break;
      const mark = li.querySelector("span");
      if (e.ok) { mark.className = "ok"; mark.textContent = "✓"; }
      else { mark.className = "fail"; mark.textContent = (e.error || "failed").replace(/^bad_command: /, ""); }
      break;
    }
    case "confirm":
      if (e.ahead?.length) {
        const list = e.ahead.map((k) => t("ahead_" + k)).join(", ");
        askCard(e.id, t("aheadTitle"), `${list}. ${t("aheadBody")}`, t("aheadYes"), t("aheadNo"), (ok) => call("confirm", { id: e.id, approved: ok }), e.countdown_s);
        speak(`${t("aheadTitle")} ${list}`);
        break;
      }
      if (e.auto) {
        askCard(e.id, t("goesTitle"), aboutTo(e.summary), t("now"), t("cancel"), (ok) => call("confirm", { id: e.id, approved: ok }), e.countdown_s, null, true);
        break;
      }
      askCard(e.id, t("confirmTitle"), e.rest ? `${e.summary}. ${t("restOfTask")}` : e.summary, t("allow"), t("deny"), (ok, always) => call("confirm", { id: e.id, approved: ok, always }), e.countdown_s,
        e.always ? t("alwaysAllow", { name: e.always[0], app: appName(e.always[1]) }) : null);
      speak(`${t("confirmTitle")} ${e.summary}`);
      break;
    case "task":
      // A task this window did not start (Claude Code over MCP): show what it is.
      if (e.state === "active" && e.title) touchChat(e.title); // a spoken request names the chat too
      if (e.state === "active") { running = true; if (!steps) newTask(e.title); }
      else if (e.state === "done") finish("good", t("done"));
      else finish("bad", t("taskStopped"));
      saveHistory(e);
      break;
    case "error":
      notHeard();
      feed(el("div", { class: "error" }, whyStopped(e.message)));
      // Refused before it began (nothing heard, no key): nothing to stop.
      if (!running) finish("");
      break;
    case "stopped":
      notHeard();
      if (steps) finish("bad", t("stopped")); else label(t("stopped"));
      break;
    case "ended":
      if (e.reason) feed(el("div", { class: "error" }, t("sessionEnded", { why: e.reason })));
      finish(e.reason ? "bad" : "", e.reason ? t("taskStopped") : "");
      break;
  }
}

function saveHistory(e) {
  if (e.state !== "done" && e.state !== "stopped") return;
  const h = JSON.parse(localStorage.getItem("history") || "[]");
  h.unshift({ title: e.title, state: e.state, at: new Date().toISOString() });
  localStorage.setItem("history", JSON.stringify(h.slice(0, 50)));
}

// ---------- chats ----------
// Each chat keeps its own feed (here) and its own requests in the memory
// (the Rust side, set_chat); the brain sees this chat's requests first and
// the other chats' newest after them.
let chats = [];
let chatId = "";
let emptyTemplate = null;
let deleteArmed = 0;

function newChatObj() { return { id: crypto.randomUUID(), title: "", updated: Date.now() }; }
function saveChats() {
  localStorage.setItem("chats", JSON.stringify(chats));
  localStorage.setItem("chat:active", chatId);
  if (sharing()) invoke("mirror_chats", { chats: { chats, active: chatId } }).catch(() => {});
}
// A page on the phone starts from what this panel shows (remote.rs).
const sharing = () => !REMOTE && !!snap?.settings.remote;
function shareAll() {
  if (!sharing()) return;
  saveChats();
  for (const c of [...chats].sort((a, b) => b.updated - a.updated).slice(0, 20)) invoke("mirror_feed", { id: c.id, html: localStorage.getItem("chat:" + c.id) || "" }).catch(() => {});
}
// Another page of this same panel asked, answered or changed chat.
async function onPeer(e) {
  if (e.kind === "asked") { touchChat(e.text); newTask(e.text); saveFeed(); }
  if (e.kind === "answered") for (const c of document.querySelectorAll(".ask")) if (c.dataset.ask === e.id) c.remove();
  if (e.kind === "settings") { await load(); }
  if (e.kind === "chat" && e.id !== chatId && !busy()) {
    saveFeed();
    if (!chats.some((c) => c.id === e.id)) chats.push({ id: e.id, title: "", updated: Date.now() });
    chatId = e.id;
    showChat();
  }
  if (e.kind === "forgot") {
    localStorage.removeItem("chat:" + e.id);
    chats = chats.filter((c) => c.id !== e.id);
    if (!chats.length) chats.push(newChatObj());
    if (e.id === chatId) { chatId = chats[0].id; showChat(); } else { saveChats(); renderChatPick(); }
  }
}
function loadChats() {
  try { chats = JSON.parse(localStorage.getItem("chats") || "[]"); } catch { chats = []; }
  chatId = localStorage.getItem("chat:active") || "";
  if (!chats.length) chats.push(newChatObj());
  if (!chats.some((c) => c.id === chatId)) chatId = chats[0].id;
  saveChats();
}
// The feed as shown, without questions that can no longer be answered.
function saveFeed() {
  if (!chatId) return;
  const copy = $("feed").cloneNode(true);
  for (const n of copy.querySelectorAll(".ask, .empty, .hearing, .sending, button.wrong, .goon")) n.remove();
  try { localStorage.setItem("chat:" + chatId, copy.innerHTML); } catch { /* full: keep going */ }
  if (sharing()) invoke("mirror_feed", { id: chatId, html: copy.innerHTML }).catch(() => {});
}
function renderChatPick() {
  const title = (c) => c.title || t("untitledChat");
  $("chat-title").textContent = title(chats.find((c) => c.id === chatId) || {});
  $("chat-list").replaceChildren(...[...chats].sort((a, b) => b.updated - a.updated).map((c) =>
    el("button", { type: "button", class: "row-btn", "aria-current": String(c.id === chatId), onclick: () => { menu(null, false); switchChat(c.id); } }, title(c))));
}
function busy() { return !!steps; }
// An empty chat offers the latest requests again; the examples only until
// there is one.
function showEmpty() {
  if (!emptyTemplate) return;
  const page = emptyTemplate.cloneNode(true);
  if (REMOTE) page.querySelector('[data-i18n="emptyBody"]').textContent = t("emptyRemote");
  const asked = [];
  for (const c of [...chats].sort((a, b) => b.updated - a.updated)) {
    const box = document.createElement("div");
    box.innerHTML = localStorage.getItem("chat:" + c.id) || "";
    for (const q of [...box.querySelectorAll(".request")].reverse()) {
      const text = q.textContent.trim();
      if (text && !text.startsWith(t("cloneApp") + ":") && !asked.includes(text)) asked.push(text);
    }
    if (asked.length >= 3) break;
  }
  if (asked.length) {
    page.querySelector(".tries").replaceChildren(...asked.slice(0, 3).map((text) => el("button", { type: "button", "data-try": true, title: text }, text)));
  }
  $("feed").append(page);
}
function showChat() {
  const f = $("feed");
  f.innerHTML = localStorage.getItem("chat:" + chatId) || "";
  if (!f.children.length) showEmpty();
  steps = null; stepItems = {};
  // Saved while a task ran: it is not running now.
  for (const l of f.querySelectorAll(".log.live")) l.classList.remove("live");
  renderGo();
  renderChatPick();
  saveChats();
  call("set_chat", { id: chatId }).catch(() => {});
  f.lastElementChild?.scrollIntoView({ block: "end" });
}
function switchChat(id) {
  if (id === chatId) return;
  if (busy()) { notice(t("chatBusy")); renderChatPick(); return; }
  saveFeed();
  chatId = id;
  showChat();
}
function newChat() {
  if (busy()) { notice(t("chatBusy")); return; }
  saveFeed();
  // An empty chat is reused instead of piling up.
  const blank = chats.find((c) => !c.title);
  const c = blank || newChatObj();
  if (!blank) chats.push(c);
  c.updated = Date.now();
  chatId = c.id;
  showChat();
  $("text").focus();
}
function deleteChat() {
  if (busy()) { notice(t("chatBusy")); return; }
  if (Date.now() - deleteArmed > 4000) { deleteArmed = Date.now(); notice(t("deleteAgain")); return; }
  deleteArmed = 0;
  const gone = chatId;
  localStorage.removeItem("chat:" + gone);
  call("forget_chat", { id: gone }).catch(() => {});
  chats = chats.filter((c) => c.id !== gone);
  if (!chats.length) chats.push(newChatObj());
  chatId = [...chats].sort((a, b) => b.updated - a.updated)[0].id;
  showChat();
  notice(t("chatDeleted"));
}
function touchChat(text) {
  const c = chats.find((x) => x.id === chatId);
  if (!c) return;
  if (!c.title) c.title = text.length > 48 ? text.slice(0, 47) + "…" : text;
  c.updated = Date.now();
  saveChats();
  renderChatPick();
}

// The engine's reasons for stopping, in the user's language.
function whyStopped(m) {
  const k = [["nobody answered the question", "whyUnanswered"], ["you did not allow a step", "whyDenied"], ["blocked for safety", "whyBlocked"]].find(([s]) => m.includes(s));
  return k ? t(k[1]) : m;
}

// ---------- composer ----------

async function sendText() {
  const box = $("text");
  const text = box.value.trim();
  if (!text) return;
  if (!busy() && !REMOTE && CLONE_WORDS.test(text)) { box.value = ""; await cloneRequest(text); return; }
  box.value = "";
  menu(null, false);
  touchChat(text);
  newTask(text);
  saveFeed();
  waitForAnswer();
  await call("send_text", { text }).catch(() => { clearTimeout(waitTimer); if (!running) finish(""); });
}

function talkState(state) {
  if (state === "ready" || state === "off") {
    handsFree = state === "ready";
    $("hands").setAttribute("aria-checked", String(handsFree));
    talking = false;
    $("talk").classList.remove("listening");
    $("talk").disabled = handsFree || !snap.settings.stt || live !== "off";
    return;
  }
  talking = state === "listening";
  $("talk").classList.toggle("listening", talking);
  if (state === "listening") {
    hearing?.remove();
    hearing = feed(el("div", { class: "request hearing" }, t("listening")));
    if (!running) { closeLog(""); stepItems = {}; renderGo(); }
  }
  if (state === "sent") { sending?.remove(); sending = label(t("talkSent")); sending.classList.add("sending"); waitForAnswer(); }
}

// Live: one model hears the user and watches the screen until it is turned
// off. Its company needs a key; the consent question names it the first time.
async function toggleLive() {
  if (live !== "off") { call("live_mode", { on: false }).catch(() => {}); return; }
  const v = vendor(snap.settings.live_provider), k = KEY_OF[v];
  if (k && !snap.keys[k]) { notice(t("liveNeedsKey", { name: PROVIDER_NAMES[v] || (k === "GEMINI_API_KEY" ? "Google Gemini" : "OpenAI") })); renderSettings(1); showSheet(true); return; }
  if (busy()) { notice(t("liveBusy")); return; }
  call("live_mode", { on: true }).catch(() => liveState({ state: "off" }));
}
function liveState({ state, error }) {
  const was = live;
  live = state;
  $("live").setAttribute("aria-checked", String(live === "on"));
  $("live").classList.toggle("starting", live === "starting");
  renderMain();
  if (live === "on") label(t("liveOn"));
  if (live === "off" && was !== "off") {
    hearing?.remove(); hearing = null;
    closeLog("");
    renderGo();
    if (error === "idle") label(t("liveIdle"));
    else if (error) feed(el("div", { class: "error" }, t("liveFailed", { why: error })));
    else if (was === "on") label(t("liveOff"));
  }
  saveFeed();
}

// ---------- clone an app ----------

// "clona la calculadora", "clone https://example.com": opens the clone sheet filled in.
const CLONE_WORDS = /^(?:por favor,?\s+)?(?:clona(?:r|me|te)?|clóname|clone)\s+\S/i;
const plainName = (s) => s.toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "");

async function cloneRequest(text) {
  const url = text.match(/https?:\/\/\S+|\b(?:[a-z0-9-]+\.)+[a-z]{2,}(?:\/\S*)?/i)?.[0] || "";
  const apps = await call("list_apps").catch(() => []);
  const words = plainName(text).split(/[^a-z0-9]+/).filter((w) => w.length > 3);
  const app = url ? null : apps.find((a) => words.some((w) => plainName(`${a.name} ${a.title}`).includes(w)));
  renderClone(apps, { url, app: app?.name || "", request: text });
  showSheet(true);
}

function renderClone(apps, { url = "", app = "", request = "" } = {}) {
  const root = $("sheet");
  root.innerHTML = "";
  const id = `c-${crypto.randomUUID().slice(0, 13)}`;
  let looks = 0;
  const from = el("select", {}, el("option", { value: "" }, t("cloneWeb")),
    apps.map((a) => el("option", { value: a.name }, a.title ? `${appName(a.name)}: ${a.title.slice(0, 40)}` : appName(a.name))));
  from.value = app || (url || !apps.length ? "" : apps[0].name);
  const address = textInput(url, { placeholder: "https://" });
  const name = textInput(app || (url ? url.replace(/^https?:\/\//, "").split("/")[0] : ""), { maxlength: 60 });
  const ask = el("textarea", { rows: 2 });
  ask.value = request;
  const strip = el("div", { class: "looks" });
  const appTitle = () => (apps.find((a) => a.name === from.value)?.title || from.value.replace(/\.exe$/i, "")).slice(0, 60);
  if (app) name.value = appTitle();
  const look = el("button", { class: "btn", type: "button" }, t("cloneLook"));
  look.addEventListener("click", async () => {
    look.disabled = true;
    try {
      const r = await call("clone_look", { id, appName: from.value });
      looks = r.count;
      strip.append(el("img", { src: r.picture, alt: `${from.value} ${r.count}` }));
      if (!name.value) name.value = appTitle();
    } catch { /* call() showed why */ }
    look.disabled = looks >= 6;
  });
  const web = field(t("cloneUrl"), address, t("cloneUrlHelp"));
  const shots = el("div", {}, look, el("p", { class: "small" }, t("cloneLookHelp")), strip);
  const pick = () => { web.classList.toggle("hidden", !!from.value); shots.classList.toggle("hidden", !from.value); };
  from.addEventListener("change", pick);
  pick();
  const vendorName = PROVIDER_NAMES[vendor(snap.settings.provider)] || snap.settings.provider;
  const start = el("button", { class: "btn primary", type: "button" }, t("cloneStart"));
  start.addEventListener("click", async () => {
    const link = from.value ? "" : address.value.trim();
    if (!link && !looks) { notice(t("cloneNeed")); return; }
    start.disabled = true;
    const title = name.value.trim() || from.value || link;
    try {
      await call("clone_start", { id, name: title, url: link, request: ask.value.trim() });
    } catch { start.disabled = false; return; }
    showSheet(false);
    touchChat(`${t("cloneApp")}: ${title}`);
    feed(el("div", { class: "request" }, `${t("cloneApp")}: ${title}`));
    feed(el("div", { class: "clone-card", "data-clone": id }, el("p", {}, t("cloneStarting")),
      el("button", { class: "btn", type: "button", "data-clone-stop": id }, t("stop"))));
    saveFeed();
  });
  root.append(
    el("h1", {}, t("cloneTitle")), el("p", {}, t("cloneIntro")),
    field(t("cloneFrom"), from), web, shots,
    field(t("cloneName"), name), field(t("cloneAsk"), ask, t("cloneAskHelp")),
    el("p", { class: "small" }, t("cloneSends", { provider: vendorName })),
    el("div", { class: "steps-nav" },
      el("button", { class: "btn", type: "button", onclick: () => showSheet(false) }, t("cancel")), start),
  );
}

// The card may be in another chat's saved feed: update it there too.
function onClone(e) {
  const update = (root) => {
    const card = root.querySelector(`[data-clone="${e.id}"]`);
    if (!card) return false;
    const say = {
      looking: t("cloneLooking"), writing: t("cloneWriting"), checking: t("cloneChecking"),
      improving: t("cloneImproving", { n: e.round }),
      done: t("cloneDone", { passed: e.passed, checks: e.checks }),
      error: t("cloneFailed", { why: e.message || "" }),
    }[e.step];
    if (say) card.querySelector("p").textContent = say;
    if (e.step === "done" || e.step === "error") card.querySelectorAll("button").forEach((b) => b.remove());
    if (e.step === "done") {
      card.append(el("button", { class: "btn primary", type: "button", "data-clone-open": e.id }, t("cloneOpen")),
        el("button", { class: "btn", type: "button", "data-clone-folder": e.id }, t("cloneFolder")));
    }
    return true;
  };
  if (update($("feed"))) { saveFeed(); return; }
  for (const c of chats) {
    const box = document.createElement("div");
    box.innerHTML = localStorage.getItem(`chat:${c.id}`) || "";
    if (update(box)) { localStorage.setItem(`chat:${c.id}`, box.innerHTML); return; }
  }
}

// Saved chats are HTML: their buttons work by what they carry.
function onFeedClick(e) {
  const b = e.target.closest("button");
  if (!b) return;
  if (b.hasAttribute("data-try")) { $("text").value = b.textContent; $("text").focus(); renderGo(); return; }
  if (b.dataset.moved) {
    call("files_undo", { id: b.dataset.moved }).then((r) => {
      if (r.left) notice(t("undoneSome", { back: r.back, left: r.left })); else b.replaceWith(t("undone"));
      saveFeed();
    }).catch(() => {});
    return;
  }
  if (b.dataset.learned) {
    call("learned_undo", { kind: b.dataset.learned, id: b.dataset.id }).then(() => { b.replaceWith(t("undone")); saveFeed(); }).catch(() => {});
    return;
  }
  if (b.dataset.cloneOpen) call("clone_open", { id: b.dataset.cloneOpen, inFolder: false }).catch(() => {});
  else if (b.dataset.cloneFolder) call("clone_open", { id: b.dataset.cloneFolder, inFolder: true }).catch(() => {});
  else if (b.dataset.cloneStop) call("clone_stop").catch(() => {});
}

// ---------- sheet: onboarding and settings ----------

function showSheet(on) {
  $("main-view").classList.toggle("hidden", on);
  $("sheet-view").classList.toggle("hidden", !on);
  $("sheet-view").scrollTop = 0;
  if (on) menu(null, false);
}

function field(labelText, input, help) {
  return el("label", { class: "field" }, el("span", {}, labelText), input, help ? el("small", {}, help) : null);
}
function textInput(value, attrs = {}) { return el("input", { type: "text", value: value || "", spellcheck: "false", ...attrs }); }
const KEY_NAMES = { OPENAI_API_KEY: "OpenAI", ANTHROPIC_API_KEY: "Anthropic", GEMINI_API_KEY: "Google Gemini", OPENROUTER_API_KEY: "OpenRouter", GROQ_API_KEY: "Groq", DEEPSEEK_API_KEY: "DeepSeek", AI_GATEWAY_API_KEY: "Vercel AI Gateway", OPENAI_COMPATIBLE_API_KEY: "OpenAI-compatible", OLLAMA_API_KEY: "Ollama", DEEPGRAM_API_KEY: "Deepgram" };
function keyInput(name) {
  const saved = snap.keys[name];
  return field(t("keyFor", { name: KEY_NAMES[name] || name }), el("input", { type: "password", "data-key": name, placeholder: saved ? t("keySaved") + " ✓" : t("keyPlaceholder"), autocomplete: "off" }));
}
function collectKeys(root) {
  const keys = {};
  for (const i of root.querySelectorAll("input[data-key]")) if (i.value.trim()) keys[i.dataset.key] = i.value.trim();
  return keys;
}

// ---------- model picker ----------
// One picker per role: the provider, then the model from that provider's own
// list (read with its key by the brain's Python: list_models), or one typed.
const PROVIDER_NAMES = {
  openai: "OpenAI", anthropic: "Anthropic", gemini: "Google Gemini", openrouter: "OpenRouter", deepseek: "DeepSeek",
  vercel: "Vercel AI Gateway", groq: "Groq", ollama: "Ollama", lmstudio: "LM Studio", vllm: "vLLM",
  "openai-compatible": "OpenAI-compatible", chatgpt: "ChatGPT (Codex)",
};
const ROLE_VENDORS = {
  planner: ["openai", "anthropic", "gemini", "openrouter", "deepseek", "vercel", "ollama", "lmstudio", "vllm", "openai-compatible", "chatgpt"],
  decider: ["openai", "anthropic", "gemini", "openrouter", "deepseek", "vercel", "ollama", "lmstudio", "vllm", "openai-compatible"],
  stt: ["openai", "gemini", "deepseek", "groq", "openai-compatible"],
};
// What each provider is best at for each role (shown first, marked).
const RECOMMENDED = {
  planner: { openai: "gpt-6-luna", anthropic: "claude-haiku-5-5", gemini: "gemini-3.1-flash-lite", openrouter: "anthropic/claude-haiku-5.5", deepseek: "deepseek-flash" },
  decider: { openai: "gpt-6-luna", gemini: "gemini-decision-2" },
  stt: { openai: "gpt-4o-mini-transcribe", gemini: "gemini-3.1-flash-lite", deepseek: "asr", groq: "whisper-large-v3-turbo" },
};
const NO_LIST = ["chatgpt"];
const EFFORTS = ["off", "low", "medium", "high"];
// Their model lists are public: shown before a key is typed.
const PUBLIC_LIST = ["openrouter", "vercel"];
const modelCache = new Map();

function keyFromSheet(name) {
  for (const i of document.querySelectorAll(`input[data-key="${name}"]`)) if (i.value.trim()) return i.value.trim();
  return null;
}

function fetchModels(v) {
  const k = KEY_OF[v];
  const typed = k ? keyFromSheet(k) : null;
  const id = v + "|" + (typed || "");
  if (!modelCache.has(id)) {
    const p = invoke("list_models", { vendor: v, key: typed });
    p.catch(() => modelCache.delete(id));
    modelCache.set(id, p);
  }
  return modelCache.get(id);
}

// role: planner | decider | stt. spec: "vendor:model", or "" (decider: the
// offline check; stt: no voice). inlineKey: show the vendor's key field here
// when it is not saved (the wizard); Settings has its own keys section.
function modelPicker(role, spec, { inlineKey = false, onChange = () => {} } = {}) {
  let v = vendor(spec) || (role === "planner" ? ROLE_VENDORS.planner[0] : "");
  let current = spec.includes(":") ? spec.slice(spec.indexOf(":") + 1) : "";
  // The @level variant (reasoning effort): "deepseek-flash@high".
  let effort = "";
  const at = current.lastIndexOf("@");
  if (at > 0 && EFFORTS.includes(current.slice(at + 1).toLowerCase())) {
    effort = current.slice(at + 1).toLowerCase();
    current = current.slice(0, at);
  }
  const none = role === "decider" ? t("deciderNone") : role === "stt" ? t("sttNone") : null;
  const vendorSel = el("select", { "aria-label": t("pickProvider") });
  if (none) vendorSel.append(el("option", { value: "" }, none));
  const vendors = [...ROLE_VENDORS[role]];
  if (v && !vendors.includes(v)) vendors.push(v);
  for (const id of vendors) vendorSel.append(el("option", { value: id }, PROVIDER_NAMES[id] || id));
  vendorSel.value = v;
  const modelSel = el("select", { "aria-label": t("pickModel") });
  const other = textInput(current, { placeholder: t("modelIdPlaceholder"), "aria-label": t("modelId") });
  const status = el("small", { class: "picker-status" });
  const effortSel = el("select", { "aria-label": t("effort") },
    el("option", { value: "" }, t("effortAuto")),
    ...EFFORTS.map((e) => el("option", { value: e }, t("effort_" + e))));
  effortSel.value = effort;
  const effortRow = role === "stt" ? null
    : el("label", { class: "field picker-effort" }, el("span", {}, t("effort")), effortSel, el("small", {}, t("effortHelp")));
  const keyBox = el("div");
  const modelRow = el("div", { class: "picker-model" }, modelSel, other);
  const reload = el("button", { class: "btn small", type: "button", onclick: () => { modelCache.clear(); load(); } }, t("reloadModels"));
  const box = el("div", { class: "picker" },
    el("div", { class: "field" }, el("span", {}, t("role_" + role)), vendorSel, el("small", {}, t("role_" + role + "Help"))),
    keyBox, modelRow, effortRow, el("div", { class: "picker-foot" }, status, reload));

  const showOther = (on) => { other.classList.toggle("hidden", !on); if (on && !other.value) other.focus(); };
  const renderKey = () => {
    keyBox.innerHTML = "";
    const k = KEY_OF[v];
    if (inlineKey && k && !NO_KEY.includes(v) && !snap.keys[k] && !document.querySelector(`input[data-key="${k}"]`)) {
      const f = keyInput(k);
      f.querySelector("input").addEventListener("change", () => { modelCache.clear(); load(); });
      keyBox.append(f);
    }
  };
  async function load() {
    modelSel.innerHTML = "";
    status.textContent = "";
    status.classList.remove("bad");
    if (!v) { modelRow.classList.add("hidden"); reload.classList.add("hidden"); effortRow?.classList.add("hidden"); onChange(); return; }
    modelRow.classList.remove("hidden");
    effortRow?.classList.toggle("hidden", NO_LIST.includes(v));
    reload.classList.toggle("hidden", NO_LIST.includes(v));
    const rec = RECOMMENDED[role][v];
    if (NO_LIST.includes(v)) {
      modelSel.classList.add("hidden"); showOther(true); other.value = current || rec || ""; onChange(); return;
    }
    const k = KEY_OF[v];
    if (k && !NO_KEY.includes(v) && !PUBLIC_LIST.includes(v) && !snap.keys[k] && !keyFromSheet(k)) {
      modelSel.classList.add("hidden"); showOther(true); if (!other.value) other.value = rec || "";
      status.textContent = t("modelsNeedKey", { name: PROVIDER_NAMES[v] || v });
      onChange(); return;
    }
    modelSel.classList.remove("hidden");
    modelSel.append(el("option", { value: "" }, t("loadingModels")));
    modelSel.disabled = true;
    let list = [];
    try {
      const r = await fetchModels(v);
      list = (r.models || []).filter((m) => m[role]);
    } catch (e) {
      status.textContent = t("modelsFailed", { why: String(e) });
      status.classList.add("bad");
    }
    modelSel.disabled = false;
    modelSel.innerHTML = "";
    const ids = list.map((m) => m.id);
    if (rec && !ids.includes(rec) && !list.length) ids.unshift(rec);
    const label = (m) => {
      let text = m.name && m.name !== m.id ? `${m.name} (${m.id})` : m.id;
      if (m.id === rec) text += " · " + t("recommended");
      if (role === "planner" && m.vision == null) text += " · " + t("visionUnknown");
      return text;
    };
    const ordered = [...list].sort((a, b) => (b.id === rec) - (a.id === rec));
    for (const m of ordered) modelSel.append(el("option", { value: m.id }, label(m)));
    if (!list.length && rec) modelSel.append(el("option", { value: rec }, rec + " · " + t("recommended")));
    modelSel.append(el("option", { value: "__other" }, t("otherModel")));
    const want = current || rec;
    if (want && [...modelSel.options].some((o) => o.value === want)) { modelSel.value = want; showOther(false); }
    else if (want) { modelSel.value = "__other"; other.value = want; showOther(true); }
    else { modelSel.selectedIndex = 0; showOther(modelSel.value === "__other"); }
    if (list.length) status.textContent = list.length === 1 ? t("modelsFoundOne") : t("modelsFound", { n: list.length });
    onChange();
  }
  vendorSel.addEventListener("change", () => { v = vendorSel.value; current = ""; other.value = ""; renderKey(); load(); });
  modelSel.addEventListener("change", () => { showOther(modelSel.value === "__other"); current = modelSel.value === "__other" ? other.value : modelSel.value; onChange(); });
  other.addEventListener("input", () => { current = other.value.trim(); onChange(); });
  effortSel.addEventListener("change", () => { effort = effortSel.value; onChange(); });
  renderKey();
  load();
  return {
    el: box,
    value() {
      if (!v) return "";
      const m = modelSel.classList.contains("hidden") || modelSel.value === "__other" || !modelSel.value ? other.value.trim() : modelSel.value;
      if (!m) return "";
      const e = effortRow && !NO_LIST.includes(v) ? effortSel.value : "";
      return `${v}:${m}${e ? "@" + e : ""}`;
    },
  };
}

// Onboarding: welcome, model, key (and voice), what is sent, the shortcut.
const wizard = { step: 0, preset: "openai", voice: "", keys: {}, language: "" };

function renderWizard() {
  const root = $("sheet");
  root.innerHTML = "";
  const total = 4;
  const nav = (backOk, nextLabel, onNext) => el("div", { class: "steps-nav" },
    backOk ? el("button", { class: "btn", onclick: () => { wizard.step--; renderWizard(); } }, t("back")) : el("span"),
    el("button", { class: "btn primary", onclick: onNext }, nextLabel));
  const progress = () => el("p", { class: "progress" }, t("stepOf", { n: wizard.step, total }));
  const p = PRESETS[wizard.preset];

  if (wizard.step === 0) {
    // The language first: Windows may be in English for someone who reads Spanish.
    const langs = el("div", { class: "langs", role: "group", "aria-label": t("uiLanguage") });
    for (const [code, name] of [["en", "English"], ["es", "Español"]]) {
      langs.append(el("button", { type: "button", "aria-pressed": String(LANG === code), onclick: () => {
        wizard.language = code; setLanguage(code); renderStatus(); renderWizard();
      } }, name));
    }
    root.append(langs, el("h1", {}, t("welcomeTitle")), el("p", {}, t("welcomeBody")),
      nav(false, t("start"), () => { wizard.step = 1; renderWizard(); }));
  } else if (wizard.step === 1) {
    const grid = el("div", { class: "providers" });
    for (const [id, pr] of Object.entries(PRESETS)) {
      grid.append(el("button", { "aria-pressed": String(id === wizard.preset), onclick: () => { wizard.preset = id; wizard.models = null; renderWizard(); } },
        pr.name, el("small", {}, pr.note)));
    }
    grid.append(el("button", { "aria-pressed": String(wizard.preset === "custom"), onclick: () => { wizard.preset = "custom"; wizard.models = null; renderWizard(); } },
      t("customModel"), el("small", {}, t("customModelNote"))));
    root.append(progress(), el("h1", {}, t("modelTitle")), el("p", {}, t("modelBody")), grid,
      nav(true, t("next"), () => { wizard.step = 2; renderWizard(); }));
  } else if (wizard.step === 2) {
    // The key first, then the models for each role from the provider's own list.
    const box = el("div");
    root.append(box);
    box.append(progress(), el("h1", {}, t("modelsTitle")), el("p", {}, t("modelsBody")));
    const custom = wizard.preset === "custom";
    const base = custom ? { provider: wizard.models?.provider || "", decider: "", stt: "" } : p;
    const keyName = KEY_OF[vendor(base.provider)];
    if (keyName && !custom) box.append(keyInput(keyName));
    const m = wizard.models || { provider: base.provider, decider: base.decider, stt: base.stt };
    const pickers = {
      provider: modelPicker("planner", m.provider, { inlineKey: true }),
      decider: modelPicker("decider", m.decider, { inlineKey: true }),
      stt: modelPicker("stt", m.stt, { inlineKey: true }),
    };
    box.append(pickers.provider.el, pickers.decider.el, pickers.stt.el);
    root.append(nav(true, t("next"), () => {
      const chosen = { provider: pickers.provider.value(), decider: pickers.decider.value(), stt: pickers.stt.value() };
      if (!chosen.provider) { notice(t("pickPlanner")); return; }
      Object.assign(wizard.keys, collectKeys(box));
      for (const spec of [chosen.provider, chosen.decider, chosen.stt]) {
        const v = vendor(spec), k = KEY_OF[v];
        if (spec && k && !NO_KEY.includes(v) && !wizard.keys[k] && !snap.keys[k]) {
          notice(t("needKey", { name: PROVIDER_NAMES[v] || v })); return;
        }
      }
      wizard.models = chosen;
      wizard.step = 3; renderWizard();
    }));
  } else if (wizard.step === 3) {
    root.append(progress(), el("h1", {}, t("disclosureTitle")), el("p", {}, t("disclosureBody")), el("p", {}, t("disclosureLocal")),
      nav(true, t("next"), () => { wizard.step = 4; renderWizard(); }));
  } else {
    const key = snap.settings.shortcut.replace("Control", "Ctrl");
    root.append(progress(), el("h1", {}, t("shortcutTitle")), el("p", {}, t("shortcutBody", { key: key })),
      nav(true, t("finish"), finishWizard));
  }
}

async function finishWizard() {
  const m = wizard.models;
  const settings = { ...snap.settings, provider: m.provider, decider: m.decider, stt: m.stt, onboarded: true };
  if (wizard.language) settings.language = wizard.language;
  await call("save_settings", { settings, keys: wizard.keys });
  wizard.keys = {};
  await load();
  showSheet(false);
  refreshApps();
  label(t("allSet"));
}

function renderSettings(tab = 0) {
  const s = { ...snap.settings };
  const root = $("sheet");
  root.innerHTML = "";
  let renderKeys = () => {};
  const changed = () => renderKeys();
  const provider = modelPicker("planner", s.provider, { onChange: changed });
  const decider = modelPicker("decider", s.decider, { onChange: changed });
  const stt = modelPicker("stt", s.stt, { onChange: changed });
  const liveSel = el("select", {}, [["", t("liveNone")], ["gemini-live:gemini-live-1", "Gemini Live"], ["openai-realtime:gpt-realtime-2.1", t("liveOpenAI")]]
    .map(([v, name]) => el("option", { value: v }, name)));
  if (![...liveSel.options].some((o) => o.value === s.live_provider)) liveSel.append(el("option", { value: s.live_provider }, s.live_provider));
  liveSel.value = s.live_provider;
  const liveKey = el("div");
  const renderLiveKey = () => { const k = KEY_OF[vendor(liveSel.value)]; liveKey.replaceChildren(...(k ? [keyInput(k)] : [])); };
  liveSel.addEventListener("change", renderLiveKey);
  renderLiveKey();
  const lang = textInput(s.stt_language, { maxlength: 5 });
  const shortcut = textInput(s.shortcut);
  const wordsBox = el("input", { type: "checkbox", checked: s.live_words });
  const speakBox = el("input", { type: "checkbox", checked: s.speak_replies });
  const companionBox = el("input", { type: "checkbox", checked: s.companion });
  const privateBox = el("input", { type: "checkbox", checked: s.private_only });
  const toolsBox = el("input", { type: "checkbox", checked: s.share_for_tools });
  const waitSel = el("select", {}, [3, 5, 10].map((n) => el("option", { value: String(n) }, t("seconds", { n }))));
  waitSel.value = String(s.send_wait || 3);
  const askBox = el("input", { type: "checkbox", checked: s.ask_before_risky !== false });
  const learnBox = el("input", { type: "checkbox", checked: s.learn !== false });
  const rememberBox = el("input", { type: "checkbox", checked: s.remember !== false });
  const uiLang = el("select", {}, ["auto", "en", "es"].map((v) => el("option", { value: v }, v === "auto" ? t("auto") : v === "en" ? "English" : "Español")));
  uiLang.value = s.language || "auto";
  const keysBox = el("div");
  const keysTitle = el("h2", {}, t("keys"));
  const keysHelp = el("p", {}, t("keysHelp"));
  renderKeys = () => {
    // Typed, unsaved keys survive a re-render.
    const typed = collectKeys(keysBox);
    keysBox.innerHTML = "";
    const names = neededKeys({ provider: provider.value(), decider: decider.value(), stt: stt.value() });
    for (const k of names) {
      const f = keyInput(k);
      const input = f.querySelector("input");
      if (typed[k]) input.value = typed[k];
      input.addEventListener("change", () => modelCache.clear());
      keysBox.append(f);
    }
    keysTitle.classList.toggle("hidden", !names.length);
    keysHelp.classList.toggle("hidden", !names.length);
  };
  renderKeys();

  let driveAllowed = s.drive_allowed;
  const driveBox = el("div", { class: "drive-box" });
  const renderDrive = () => {
    driveBox.innerHTML = "";
    driveBox.append(el("p", {}, t("driveBody")));
    if (driveAllowed) {
      driveBox.append(el("p", {}, el("strong", {}, t("driveAllowed"))),
        el("button", { class: "btn danger", type: "button", onclick: () => { driveAllowed = false; renderDrive(); } }, t("driveRevoke")));
    } else {
      const word = textInput("", { placeholder: "drive", "aria-label": t("driveType") });
      word.addEventListener("input", () => { if (word.value.trim().toLowerCase() === "drive") { driveAllowed = true; renderDrive(); } });
      driveBox.append(field(t("driveType"), word));
    }
  };
  renderDrive();

  const check = (box, name) => el("label", { class: "check" }, box, el("span", {}, t(name), el("small", {}, t(name + "Help"))));
  const button = (name, onclick, cls = "btn") => el("button", { class: cls, type: "button", onclick }, t(name));
  const panels = {
    modelsSection: [provider.el, decider.el, stt.el, keysTitle, keysHelp, keysBox],
    voiceSection: [field(t("language"), lang, t("languageHelp")), field(t("shortcut"), shortcut, t("shortcutHelp")), check(wordsBox, "liveWords"), check(speakBox, "speak"),
      ...(s.live_provider ? [field(t("liveModel"), liveSel, t("liveModelHelp")), liveKey] : [])],
    permitSection: [check(askBox, "askRisky"), field(t("sendWait"), waitSel, t("sendWaitHelp")), check(privateBox, "privateOnly"), check(toolsBox, "shareTools"),
      el("h2", {}, t("driveSection")), driveBox],
    usageSection: [usageTable()],
    memorySection: [check(learnBox, "learn"), learnedList(), check(rememberBox, "remember"),
      el("div", { class: "line" }, button("forget", async () => { await call("forget_memory"); notice(t("forgotten")); }))],
    generalSection: [field(t("uiLanguage"), uiLang), check(companionBox, "companion"), remotePart(s),
      el("details", {}, el("summary", {}, t("advanced")),
        el("div", { class: "line" }, button("restartBrain", () => call("restart_brain")), button("quit", () => call("quit"), "btn danger")))],
  };
  const pages = Object.entries(panels).map(([name, nodes]) => el("div", { class: "panel", role: "tabpanel", "aria-label": t(name) }, nodes));
  const tabs = Object.keys(panels).map((name) => el("button", { type: "button", role: "tab" }, t(name)));
  const openTab = (n) => {
    tabs.forEach((b, i) => { b.setAttribute("aria-selected", String(i === n)); b.tabIndex = i === n ? 0 : -1; pages[i].hidden = i !== n; });
    $("sheet-view").scrollTop = 0;
  };
  tabs.forEach((b, i) => {
    b.addEventListener("click", () => openTab(i));
    b.addEventListener("keydown", (e) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (step) { const n = (i + step + tabs.length) % tabs.length; openTab(n); tabs[n].focus(); }
    });
  });
  openTab(tab);

  root.append(
    el("div", { class: "tabs", role: "tablist", "aria-label": t("settings") }, tabs), ...pages,
    el("div", { class: "steps-nav save-bar" },
      el("button", { class: "btn", type: "button", onclick: () => showSheet(false) }, t("cancel")),
      el("button", { class: "btn primary", type: "button", onclick: async () => {
        if (!provider.value()) { notice(t("pickPlanner")); return; }
        const settings = { ...s, provider: provider.value(), decider: decider.value(), stt: stt.value(),
          stt_language: lang.value.trim(), shortcut: shortcut.value.trim(), live_words: wordsBox.checked, live_provider: liveSel.value, speak_replies: speakBox.checked,
          companion: companionBox.checked, private_only: privateBox.checked, share_for_tools: toolsBox.checked, ask_before_risky: askBox.checked, send_wait: Number(waitSel.value), remember: rememberBox.checked, learn: learnBox.checked, drive_allowed: driveAllowed, language: uiLang.value };
        if (!settings.drive_allowed && settings.mode === "drive") settings.mode = "dry-run";
        await call("save_settings", { settings, keys: { ...collectKeys(liveKey), ...collectKeys(keysBox) } });
        await load();
        setLanguage(snap.settings.language);
        showSheet(false);
        notice(t("saved"));
      } }, t("save"))),
  );
}

// The same panel on a phone or another computer: works at once, without Save.
function remotePart(s) {
  const box = el("div");
  const change = async (on, renew) => {
    try { draw(await call("remote_set", { on, renew })); } catch { draw(await invoke("remote_info")); }
    s.remote = snap.settings.remote = !!box.querySelector("input").checked;
    shareAll();
  };
  const draw = (r) => {
    const tick = el("input", { type: "checkbox", checked: r.on });
    tick.addEventListener("change", () => change(tick.checked, false));
    box.replaceChildren(el("h2", {}, t("remoteTitle")), el("label", { class: "check" }, tick, el("span", {}, t("remoteOn"), el("small", {}, t("remoteHelp")))));
    if (!r.on) return;
    if (!r.link) { box.append(el("p", { class: "small" }, t("remoteNoNet"))); return; }
    const ns = "http://www.w3.org/2000/svg";
    const code = document.createElementNS(ns, "svg"), dots = document.createElementNS(ns, "path");
    code.setAttribute("viewBox", `-3 -3 ${r.size + 6} ${r.size + 6}`);
    code.setAttribute("role", "img"); code.setAttribute("aria-label", t("remoteScan"));
    dots.setAttribute("d", r.qr); code.append(dots);
    box.append(el("div", { class: "pair" }, code, el("div", {}, el("p", {}, t("remoteScan")), el("code", {}, r.link.replace(/#.*/, "")),
      el("div", { class: "line" },
        el("button", { class: "btn small", type: "button", onclick: () => navigator.clipboard.writeText(r.link).then(() => notice(t("remoteCopied"))).catch(() => {}) }, t("remoteCopy")),
        el("button", { class: "btn small", type: "button", onclick: async () => { await change(true, true); notice(t("remoteRenewed")); } }, t("remoteRenew"))))),
      el("p", { class: "small" }, t("remoteWarn")));
  };
  invoke("remote_info").then(draw).catch(() => {});
  return box;
}

// What each day used, newest first, and the sum of the last 30.
function usageTable() {
  const box = el("div");
  invoke("usage_list").then(({ today, days, tasks = [] }) => {
    const rows = Object.entries(days).sort((a, b) => (a[0] < b[0] ? 1 : -1));
    if (!rows.length) { box.append(el("p", {}, t("usageNone"))); return; }
    const sum = (list) => list.reduce((s, u) => ({ in: s.in + u.in, out: s.out + u.out, calls: s.calls + u.calls, silent: s.silent + u.silent }), { in: 0, out: 0, calls: 0, silent: 0 });
    const from = new Date(`${today}T12:00`); from.setDate(from.getDate() - 29);
    const first = from.toISOString().slice(0, 10);
    const month = rows.filter(([d]) => d >= first);
    const now = sum(Object.values(days[today] || {})), all = sum(month.flatMap(([, m]) => Object.values(m)));
    const big = (name, u) => el("div", {}, el("small", {}, t(name)), el("strong", {}, amount(u.in + u.out)), el("small", {}, t("tokensInOut", { a: amount(u.in), b: amount(u.out) })));
    const day = (d) => (d === today ? t("usageToday") : new Date(`${d}T12:00`).toLocaleDateString(LANG, { weekday: "short", day: "numeric", month: "short" }));
    box.append(el("div", { class: "totals" }, big("usageToday", now), big("usageMonth", all)), howItWent(tasks.filter((x) => x.day >= first)),
      el("table", { class: "usage" }, el("thead", {}, el("tr", {}, ["usageDay", "usageModel", "usageIn", "usageOut"].map((h) => el("th", {}, t(h))))),
        el("tbody", {}, month.flatMap(([d, models]) => Object.entries(models).map(([m, u], i) =>
          el("tr", {}, el("td", {}, i ? "" : day(d)), el("td", {}, m.replace(/^[^:]+:/, "")), el("td", {}, amount(u.in)), el("td", {}, amount(u.out))))))),
      el("p", { class: "small" }, t("usageHelp"), all.silent ? " " + t("usageSilent", { n: all.silent }) : ""));
  }).catch(() => {});
  return box;
}

// How the last month's requests went, model by model.
function howItWent(tasks) {
  if (!tasks.length) return "";
  const middle = (list) => list.sort((a, b) => a - b)[Math.floor(list.length / 2)];
  const by = {};
  for (const x of tasks) (by[x.model] ||= []).push(x);
  return el("table", { class: "usage went" }, el("thead", {}, el("tr", {}, ["wentModel", "wentTasks", "wentRight", "wentTime", "wentTokens"].map((h) => el("th", {}, t(h))))),
    el("tbody", {}, Object.entries(by).map(([m, all]) => {
      // One the user stopped says nothing about the model.
      const judged = all.filter((x) => x.end !== "stopped"), right = judged.filter((x) => x.end === "done" && !x.wrong);
      return el("tr", {}, el("td", {}, m.replace(/^[^:]+:/, "")), el("td", {}, String(all.length)),
        el("td", {}, judged.length ? `${Math.round((100 * right.length) / judged.length)}%` : "–"),
        el("td", {}, lasted(1000 * middle(all.map((x) => x.seconds)))), el("td", {}, amount(middle(all.map((x) => x.tokens)))));
    })));
}

// Everything learned: to read, correct or delete. Changes here count at once.
function learnedList() {
  const box = el("div", { class: "known-list" });
  const change = async (cmd, args, done) => { try { await call(cmd, args); notice(t(done)); } catch { /* call() showed why */ } };
  const draw = async () => {
    const l = await invoke("learned_list").catch(() => null);
    box.replaceChildren();
    if (!l || !(l.skills?.length || l.preferences?.length || l.allow?.length)) { box.append(el("p", { class: "small" }, t("learnedNone"))); return; }
    const remove = (kind, id) => el("button", { class: "btn small", type: "button", onclick: async () => { await change("learned_forget", { kind, id }, "learnedGone"); draw(); } }, t("learnedDelete"));
    const group = (title, items) => { if (items.length) box.append(el("h2", {}, t(title)), ...items); };
    group("learnedSkills", l.skills.map((k) => {
      const steps = el("textarea", { rows: 7, "aria-label": k.name });
      steps.value = k.body;
      return el("details", { class: "known" }, el("summary", {}, el("b", {}, k.name), k.resting ? el("small", {}, t("learnedResting")) : null),
        el("p", { class: "small" }, k.when),
        el("div", { class: "field" }, steps),
        el("div", { class: "line" }, el("button", { class: "btn small", type: "button", onclick: () => change("learned_edit", { kind: "skill", id: k.id, text: steps.value }, "saved") }, t("save")), remove("skill", k.id)));
    }));
    group("learnedPreferences", l.preferences.map((p) => {
      const words = textInput(p.text, { maxlength: 200, "aria-label": t("learnedPreferences") });
      words.addEventListener("change", async () => { await change("learned_edit", { kind: "preference", id: p.id, text: words.value }, "saved"); draw(); });
      return el("div", { class: "known-row field" }, words, remove("preference", p.id));
    }));
    group("learnedAllowed", l.allow.map((a) => el("div", { class: "known-row" }, el("span", {}, t("allowedIn", { name: a.name, app: appName(a.app) })), remove("allow", a.id))));
  };
  draw();
  return box;
}

// ---------- start ----------

async function load() {
  snap = await invoke("snapshot");
  SYSTEM_LOCALE = snap.locale || "";
  renderStatus();
  renderMain();
}

async function main() {
  await load();
  setLanguage(snap.settings.language);
  renderStatus();
  renderMain();

  emptyTemplate = $("empty").cloneNode(true);
  loadChats();
  showChat();
  shareAll();
  wireMenus();
  $("new-chat").addEventListener("click", newChat);
  $("delete-chat").addEventListener("click", () => { deleteChat(); if (!deleteArmed) menu(null, false); });
  $("clone-app").addEventListener("click", async () => {
    renderClone(await call("list_apps").catch(() => []));
    showSheet(true);
  });
  $("feed").addEventListener("click", onFeedClick);
  await listen("clone", (ev) => onClone(ev.payload));
  await listen("agent", (ev) => onAgent(ev.payload));
  await listen("brain", (ev) => { brain = ev.payload; renderStatus(); if (brain.state === "error") notice(brain.message); });
  await listen("talk", (ev) => talkState(ev.payload));
  await listen("peer", (ev) => onPeer(ev.payload));
  await listen("opened", () => { opened = true; });
  await listen("notice", (ev) => notice(ev.payload));

  for (const b of document.querySelectorAll(".modes button")) {
    b.addEventListener("click", () => setMode(b.dataset.mode, $("app-pick").value));
  }
  $("app-pick").addEventListener("change", () => setMode(wantedMode || snap.settings.mode, $("app-pick").value).catch(() => {}));
  $("refresh-apps").addEventListener("click", refreshApps);
  $("text").addEventListener("input", renderGo);
  $("composer").addEventListener("submit", (e) => { e.preventDefault(); sendText(); });
  $("text").addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); sendText(); } });
  $("stop").addEventListener("click", () => call("stop").catch(() => {}));
  $("live").addEventListener("click", toggleLive);
  await listen("live", (ev) => liveState(ev.payload));
  $("hands").addEventListener("click", () => call("hands_free", { on: !handsFree }).catch(() => {}));
  const talkBtn = $("talk");
  talkBtn.addEventListener("pointerdown", (e) => { talkBtn.setPointerCapture(e.pointerId); call("talk", { down: true }).catch(() => {}); });
  talkBtn.addEventListener("pointerup", () => call("talk", { down: false }).catch(() => {}));
  $("open-settings").addEventListener("click", () => { if (snap.settings.onboarded) { renderSettings(); showSheet(true); } });

  if (REMOTE) {
    // A task under way when this page opened: its next steps go on below.
    if (REMOTE.mirror.busy) { running = true; newLog(); }
    showSheet(false);
    refreshApps();
    REMOTE.ready();
  } else if (snap.settings.onboarded) {
    showSheet(false);
    refreshApps();
  } else {
    renderWizard();
    showSheet(true);
  }
}

main();
