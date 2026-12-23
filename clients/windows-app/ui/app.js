// The Freefall panel: talks to the Rust side with invoke and listens to its
// events ("agent": the session, "brain": the brain's status, "talk": push to
// talk, "notice": a one-line problem).
"use strict";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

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
let stepItems = {};       // cmd_id -> <li>
let talking = false;
let handsFree = false;    // the microphone stays open between requests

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
  const dot = $("dot");
  dot.className = "dot " + brain.state;
  const text = { starting: t("brainStarting"), ready: t("brainReady"), error: t("brainError") }[brain.state] || t("noSession");
  $("status-text").textContent = brain.state === "ready" && snap ? `${text} · ${snap.settings.provider}` : text;
  $("status").title = brain.message || "";
}

// ---------- the main view ----------

const NOTES = { "dry-run": "noteDryrun", background: "noteBackground", drive: "noteDrive", guide: "noteGuide" };

function renderMain() {
  const s = snap.settings;
  for (const b of document.querySelectorAll(".modes button")) {
    b.setAttribute("aria-pressed", String(b.dataset.mode === s.mode));
    b.disabled = b.dataset.mode === "drive" && !s.drive_allowed;
    b.title = b.disabled ? t("driveOff") : "";
  }
  $("mode-note").textContent = t(NOTES[s.mode] || "noteDryrun");
  const key = s.shortcut.replace("Control", "Ctrl");
  $("hint").innerHTML = "";
  $("hint").append(s.stt ? t("hint", { key }) : t("hintNoVoice"));
  $("talk").disabled = !s.stt || handsFree;
  $("hands").disabled = !s.stt;
}

async function refreshApps() {
  const pick = $("app-pick");
  const apps = await call("list_apps").catch(() => []);
  const s = snap.settings;
  pick.innerHTML = "";
  pick.append(el("option", { value: "" }, t("wholeScreen")));
  const names = apps.map((a) => a.name);
  if (s.private_app && !names.includes(s.private_app)) apps.unshift({ name: s.private_app, title: "" });
  for (const a of apps) {
    const label = a.title ? `${a.name} — ${a.title.slice(0, 40)}` : a.name;
    pick.append(el("option", { value: a.name }, label));
  }
  pick.value = s.private_app || "";
  renderMoreApps(apps);
}

// The other apps a task may move to, when it is limited to the ones picked.
function renderMoreApps(apps) {
  const s = snap.settings;
  const more = s.more_apps || [];
  const box = $("more-apps");
  box.hidden = !s.private_app || !(s.mode === "background" || s.private_only);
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
    return el("label", { class: "check" }, tick, el("span", {}, name, title ? el("small", {}, title.slice(0, 60)) : null));
  }));
}

async function setMode(mode, app) {
  const s = snap.settings;
  if (mode === "background" && !app) { notice(t("pickApp")); return; }
  await call("set_mode", { mode, privateApp: app, privateOnly: s.private_only || false });
  s.mode = mode;
  s.private_app = app;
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
  feed(el("div", { class: "request" }, text));
  if (!busy()) stepItems = {}; // said mid-task: the steps under way go on
  steps = feed(el("ol", { class: "steps" }));
  thinking = null;
}
// What the user is saying, as understood so far.
let hearing = null;
function heard(text, last) {
  hearing ??= feed(el("div", { class: "request hearing" }));
  hearing.textContent = last ? text : `${text}…`;
  hearing.scrollIntoView({ block: "end" });
  if (last) { sending?.remove(); hearing.classList.remove("hearing"); hearing = null; saveFeed(); }
}
let sending = null; // the Transcribing line, until the words are known
function notHeard() { sending?.remove(); hearing?.remove(); hearing = null; }
function label(text) { return feed(el("div", { class: "label" }, text)); }
let thinking = null; // the Thinking line, removed when the first step shows

function speak(text) {
  if (!snap.settings.speak_replies || !window.speechSynthesis) return;
  const u = new SpeechSynthesisUtterance(text);
  u.lang = LANG === "es" ? "es-ES" : "en-US";
  speechSynthesis.cancel();
  // Hands-free must not take Freefall's own voice for a request.
  call("speaking", { on: true }).catch(() => {});
  u.onend = u.onerror = () => { if (!speechSynthesis.pending) call("speaking", { on: false }).catch(() => {}); };
  speechSynthesis.speak(u);
}

function askCard(title, body, yes, no, onAnswer, seconds) {
  const card = el("div", { class: "ask", role: "alertdialog" });
  const answer = (ok) => { card.remove(); clearInterval(timer); onAnswer(ok); };
  const yesBtn = el("button", { class: "btn primary", onclick: () => answer(true) }, yes);
  const noBtn = el("button", { class: "btn", onclick: () => answer(false) }, no);
  card.append(el("p", {}, el("strong", {}, title), " ", body), el("div", { class: "row" }, noBtn, yesBtn));
  let left = Math.floor(seconds || 0);
  let timer;
  if (left > 0) {
    const tick = () => { noBtn.textContent = `${no} (${left})`; if (left-- <= 0) { card.remove(); clearInterval(timer); } };
    tick();
    timer = setInterval(tick, 1000);
  }
  feed(card);
  yesBtn.focus();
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
      askCard(t("consentTitle"), t("consentBody", { whom: e.recipients.length ? e.recipients.join(", ") : t("consentLocal") }),
        t("accept"), t("decline"), (ok) => call("consent", { yes: ok }));
      break;
    case "ready": break;
    case "label":
      // Only until the first step shows: the steps say it from then on.
      if (e.label === "Thinking" && !(steps && steps.children.length) && !thinking) thinking = label(t("thinking"));
      // A whole file takes the model a while, and is no step of the client's.
      if (e.label.startsWith("Writing ")) label(t("writing", { name: e.label.slice(8) }));
      break;
    case "heard":
      heard(e.text, e.last);
      break;
    case "say":
      feed(el("div", { class: "reply" }, e.text));
      speak(e.text);
      break;
    case "draw":
      if (e.drawing.shape === "answer") { feed(el("div", { class: "reply" }, e.drawing.text)); speak(e.drawing.text); }
      break;
    case "planned": {
      thinking?.remove();
      thinking = null;
      if (!steps) steps = feed(el("ol", { class: "steps" }));
      const li = el("li", {}, el("code", {}, e.line), el("span", {}, "…"));
      stepItems[e.cmd_id] = li;
      steps.append(li);
      li.scrollIntoView({ block: "end" });
      break;
    }
    case "result": {
      const li = stepItems[e.cmd_id];
      if (!li) break;
      const mark = li.lastChild;
      if (e.ok) { mark.className = "ok"; mark.textContent = "✓"; }
      else { mark.className = "fail"; mark.textContent = (e.error || "failed").replace(/^bad_command: /, ""); }
      break;
    }
    case "confirm":
      askCard(t("confirmTitle"), e.summary, t("allow"), t("deny"), (ok) => call("confirm", { id: e.id, approved: ok }), e.countdown_s);
      speak(`${t("confirmTitle")} ${e.summary}`);
      break;
    case "task":
      // A task this window did not start (Claude Code over MCP): show what it is.
      if (e.state === "active" && e.title) touchChat(e.title); // a spoken request names the chat too
      if (e.state === "active" && !steps) newTask(e.title);
      if (e.state === "done") { label(t("done")); steps = null; }
      else if (e.state === "stopped") { label(t("taskStopped")); steps = null; }
      saveHistory(e);
      break;
    case "error":
      notHeard();
      feed(el("div", { class: "error" }, e.message));
      break;
    case "stopped":
      notHeard();
      label(t("stopped"));
      steps = null;
      break;
    case "ended":
      if (e.reason) feed(el("div", { class: "error" }, t("sessionEnded", { why: e.reason })));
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
  for (const n of copy.querySelectorAll(".ask, .empty, .hearing, .sending")) n.remove();
  try { localStorage.setItem("chat:" + chatId, copy.innerHTML); } catch { /* full: keep going */ }
}
function renderChatPick() {
  const pick = $("chat-pick");
  pick.innerHTML = "";
  for (const c of [...chats].sort((a, b) => b.updated - a.updated)) {
    pick.append(el("option", { value: c.id }, c.title || t("untitledChat")));
  }
  pick.value = chatId;
}
function busy() { return !!steps; }
function showChat() {
  const f = $("feed");
  f.innerHTML = localStorage.getItem("chat:" + chatId) || "";
  if (!f.children.length && emptyTemplate) f.append(emptyTemplate.cloneNode(true));
  steps = null; stepItems = {}; thinking = null;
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

// ---------- composer ----------

async function sendText() {
  const box = $("text");
  const text = box.value.trim();
  if (!text) return;
  if (!busy() && CLONE_WORDS.test(text)) { box.value = ""; await cloneRequest(text); return; }
  box.value = "";
  touchChat(text);
  newTask(text);
  saveFeed();
  waitForAnswer();
  await call("send_text", { text }).catch(() => clearTimeout(waitTimer));
}

function talkState(state) {
  if (state === "ready" || state === "off") {
    handsFree = state === "ready";
    $("hands").setAttribute("aria-pressed", String(handsFree));
    $("hands").querySelector("span").textContent = t(handsFree ? "handsOn" : "handsOff");
    talking = false;
    $("talk").classList.remove("listening");
    $("talk").disabled = handsFree || !snap.settings.stt;
    return;
  }
  talking = state === "listening";
  $("talk").classList.toggle("listening", talking);
  if (state === "listening") {
    hearing?.remove();
    hearing = feed(el("div", { class: "request hearing" }, t("listening")));
    steps = feed(el("ol", { class: "steps" })); stepItems = {};
  }
  if (state === "sent") { sending?.remove(); sending = label(t("talkSent")); sending.classList.add("sending"); waitForAnswer(); }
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
    apps.map((a) => el("option", { value: a.name }, a.title ? `${a.name} — ${a.title.slice(0, 40)}` : a.name)));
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
  if (b.dataset.cloneOpen) call("clone_open", { id: b.dataset.cloneOpen, inFolder: false }).catch(() => {});
  else if (b.dataset.cloneFolder) call("clone_open", { id: b.dataset.cloneFolder, inFolder: true }).catch(() => {});
  else if (b.dataset.cloneStop) call("clone_stop").catch(() => {});
}

// ---------- sheet: onboarding and settings ----------

function showSheet(on) {
  $("main-view").classList.toggle("hidden", on);
  $("sheet-view").classList.toggle("hidden", !on);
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

function renderSettings() {
  const s = { ...snap.settings };
  const root = $("sheet");
  root.innerHTML = "";
  let renderKeys = () => {};
  const changed = () => renderKeys();
  const provider = modelPicker("planner", s.provider, { onChange: changed });
  const decider = modelPicker("decider", s.decider, { onChange: changed });
  const stt = modelPicker("stt", s.stt, { onChange: changed });
  const lang = textInput(s.stt_language, { maxlength: 5 });
  const shortcut = textInput(s.shortcut);
  const wordsBox = el("input", { type: "checkbox", checked: s.live_words });
  const speakBox = el("input", { type: "checkbox", checked: s.speak_replies });
  const companionBox = el("input", { type: "checkbox", checked: s.companion });
  const privateBox = el("input", { type: "checkbox", checked: s.private_only });
  const toolsBox = el("input", { type: "checkbox", checked: s.share_for_tools });
  const askBox = el("input", { type: "checkbox", checked: s.ask_before_risky !== false });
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

  root.append(
    el("h1", {}, t("settings")),
    el("h2", {}, t("modelsSection")),
    provider.el, decider.el, stt.el,
    keysTitle, keysHelp, keysBox,
    el("h2", {}, t("voiceSection")),
    field(t("language"), lang, t("languageHelp")),
    field(t("shortcut"), shortcut, t("shortcutHelp")),
    el("label", { class: "check" }, wordsBox, el("span", {}, t("liveWords"), el("small", {}, t("liveWordsHelp")))),
    el("label", { class: "check" }, speakBox, el("span", {}, t("speak"), el("small", {}, t("speakHelp")))),
    el("label", { class: "check" }, companionBox, el("span", {}, t("companion"), el("small", {}, t("companionHelp")))),
    el("h2", {}, t("privacySection")),
    el("label", { class: "check" }, privateBox, el("span", {}, t("privateOnly"), el("small", {}, t("privateOnlyHelp")))),
    el("label", { class: "check" }, toolsBox, el("span", {}, t("shareTools"), el("small", {}, t("shareToolsHelp")))),
    el("label", { class: "check" }, rememberBox, el("span", {}, t("remember"), el("small", {}, t("rememberHelp")))),
    el("div", { class: "steps-nav" }, el("span"),
      el("button", { class: "btn", type: "button", onclick: async () => { await call("forget_memory"); notice(t("forgotten")); } }, t("forget"))),
    el("h2", {}, t("driveSection")), driveBox,
    el("label", { class: "check" }, askBox, el("span", {}, t("askRisky"), el("small", {}, t("askRiskyHelp")))),
    field(t("uiLanguage"), uiLang),
    el("div", { class: "steps-nav" },
      el("button", { class: "btn", type: "button", onclick: () => showSheet(false) }, t("cancel")),
      el("button", { class: "btn primary", type: "button", onclick: async () => {
        if (!provider.value()) { notice(t("pickPlanner")); return; }
        const settings = { ...s, provider: provider.value(), decider: decider.value(), stt: stt.value(),
          stt_language: lang.value.trim(), shortcut: shortcut.value.trim(), live_words: wordsBox.checked, speak_replies: speakBox.checked,
          companion: companionBox.checked, private_only: privateBox.checked, share_for_tools: toolsBox.checked, ask_before_risky: askBox.checked, remember: rememberBox.checked, drive_allowed: driveAllowed, language: uiLang.value };
        if (!settings.drive_allowed && settings.mode === "drive") settings.mode = "dry-run";
        await call("save_settings", { settings, keys: collectKeys(keysBox) });
        await load();
        setLanguage(snap.settings.language);
        showSheet(false);
        notice(t("saved"));
      } }, t("save"))),
    el("details", {}, el("summary", {}, t("advanced")),
      el("div", { class: "steps-nav" },
        el("button", { class: "btn", type: "button", onclick: () => call("restart_brain") }, t("restartBrain")),
        el("button", { class: "btn danger", type: "button", onclick: () => call("quit") }, t("quit")))),
  );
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
  $("chat-pick").addEventListener("change", (e) => switchChat(e.target.value));
  $("new-chat").addEventListener("click", newChat);
  $("delete-chat").addEventListener("click", deleteChat);
  $("clone-app").addEventListener("click", async () => {
    renderClone(await call("list_apps").catch(() => []));
    showSheet(true);
  });
  $("feed").addEventListener("click", onFeedClick);
  await listen("clone", (ev) => onClone(ev.payload));
  await listen("agent", (ev) => onAgent(ev.payload));
  await listen("brain", (ev) => { brain = ev.payload; renderStatus(); if (brain.state === "error") notice(brain.message); });
  await listen("talk", (ev) => talkState(ev.payload));
  await listen("notice", (ev) => notice(ev.payload));

  for (const b of document.querySelectorAll(".modes button")) {
    b.addEventListener("click", () => setMode(b.dataset.mode, $("app-pick").value));
  }
  $("app-pick").addEventListener("change", () => setMode(snap.settings.mode, $("app-pick").value));
  $("refresh-apps").addEventListener("click", refreshApps);
  $("composer").addEventListener("submit", (e) => { e.preventDefault(); sendText(); });
  $("text").addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); sendText(); } });
  $("stop").addEventListener("click", () => call("stop").catch(() => {}));
  $("hands").addEventListener("click", () => call("hands_free", { on: !handsFree }).catch(() => {}));
  const talkBtn = $("talk");
  talkBtn.addEventListener("pointerdown", (e) => { talkBtn.setPointerCapture(e.pointerId); call("talk", { down: true }).catch(() => {}); });
  talkBtn.addEventListener("pointerup", () => call("talk", { down: false }).catch(() => {}));
  $("open-settings").addEventListener("click", () => { if (snap.settings.onboarded) { renderSettings(); showSheet(true); } });

  if (snap.settings.onboarded) {
    showSheet(false);
    refreshApps();
  } else {
    renderWizard();
    showSheet(true);
  }
}

main();
