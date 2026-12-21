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
const VOICES = {
  openai: { name: "OpenAI", stt: "openai:gpt-4o-mini-transcribe" },
  gemini: { name: "Google Gemini", stt: "gemini:gemini-3.1-flash-lite" },
  deepseek: { name: "DeepSeek", stt: "deepseek:asr" },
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
  $("talk").disabled = !s.stt;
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
}

async function setMode(mode, app) {
  const s = snap.settings;
  if (mode === "background" && !app) { notice(t("pickApp")); return; }
  await call("set_mode", { mode, privateApp: app, privateOnly: s.private_only || false });
  s.mode = mode;
  s.private_app = app;
  renderMain();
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
  steps = feed(el("ol", { class: "steps" }));
  stepItems = {};
  thinking = null;
}
function label(text) { return feed(el("div", { class: "label" }, text)); }
let thinking = null; // the Thinking line, removed when the first step shows

function speak(text) {
  if (!snap.settings.speak_replies || !window.speechSynthesis) return;
  const u = new SpeechSynthesisUtterance(text);
  u.lang = LANG === "es" ? "es-ES" : "en-US";
  speechSynthesis.cancel();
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
      break;
    case "say":
      feed(el("div", { class: "reply" }, e.text));
      speak(e.text);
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
      if (e.state === "active" && !steps) newTask(e.title);
      if (e.state === "done") { label(t("done")); steps = null; }
      else if (e.state === "stopped") { label(t("taskStopped")); steps = null; }
      saveHistory(e);
      break;
    case "error":
      feed(el("div", { class: "error" }, e.message));
      break;
    case "stopped":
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

// ---------- composer ----------

async function sendText() {
  const box = $("text");
  const text = box.value.trim();
  if (!text) return;
  box.value = "";
  newTask(text);
  waitForAnswer();
  await call("send_text", { text }).catch(() => clearTimeout(waitTimer));
}

function talkState(state) {
  talking = state === "listening";
  $("talk").classList.toggle("listening", talking);
  if (state === "listening") { $("empty")?.remove(); label(t("listening")); steps = feed(el("ol", { class: "steps" })); stepItems = {}; }
  if (state === "sent") { label(t("talkSent")); waitForAnswer(); }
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
      grid.append(el("button", { "aria-pressed": String(id === wizard.preset), onclick: () => { wizard.preset = id; renderWizard(); } },
        pr.name, el("small", {}, pr.note)));
    }
    grid.append(el("button", { "aria-pressed": String(wizard.preset === "custom"), onclick: () => { wizard.preset = "custom"; renderWizard(); } },
      t("customModel"), el("small", {}, t("customModelNote"))));
    root.append(progress(), el("h1", {}, t("modelTitle")), el("p", {}, t("modelBody")), grid,
      nav(true, t("next"), () => { wizard.step = 2; renderWizard(); }));
  } else if (wizard.step === 2 && wizard.preset === "custom") {
    renderCustomStep(root, nav, progress);
  } else if (wizard.step === 2) {
    const keyName = KEY_OF[vendor(p.provider)];
    const box = el("div");
    box.append(progress(), el("h1", {}, t("keyTitle")), el("p", {}, t("keyBody")), keyInput(keyName));
    if (!p.stt) {
      const sel = el("select", { onchange: (ev) => { wizard.voice = ev.target.value; renderWizard(); } },
        el("option", { value: "" }, t("noVoice")),
        ...Object.entries(VOICES).map(([id, v]) => el("option", { value: id }, v.name)));
      sel.value = wizard.voice;
      box.append(el("h2", {}, t("voiceKeyTitle")), el("p", {}, t("voiceKeyBody")), field(t("voiceVendor"), sel));
      const vk = wizard.voice && KEY_OF[wizard.voice];
      if (vk && vk !== keyName) box.append(keyInput(vk));
    }
    root.append(box, nav(true, t("next"), () => {
      Object.assign(wizard.keys, collectKeys(box));
      if (!wizard.keys[keyName] && !snap.keys[keyName]) { notice(t("needKey", { name: p.name })); return; }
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

// Any model the brain can run: vendor:model, typed. The key field follows the vendor.
function renderCustomStep(root, nav, progress) {
  const box = el("div");
  const spec = textInput(wizard.custom || "", { placeholder: "deepseek:deepseek-flash", "aria-label": t("customSpec") });
  const keyBox = el("div");
  const known = el("p", { class: "known" }, t("customVendors", { list: VENDORS.join(", ") }));
  const renderKey = () => {
    keyBox.innerHTML = "";
    const k = KEY_OF[vendor(spec.value.trim())];
    if (k) keyBox.append(keyInput(k));
  };
  spec.addEventListener("input", renderKey);
  renderKey();
  box.append(progress(), el("h1", {}, t("customTitle")), el("p", {}, t("customBody")),
    field(t("customSpec"), spec, t("customSpecHelp")), known, keyBox);
  root.append(box, nav(true, t("next"), () => {
    const value = spec.value.trim();
    const v = vendor(value);
    if (!value.includes(":") || !value.split(":")[1] || !VENDORS.includes(v) && v !== "fake") {
      notice(t("customBad")); return;
    }
    Object.assign(wizard.keys, collectKeys(keyBox));
    const k = KEY_OF[v];
    if (k && !NO_KEY.includes(v) && !wizard.keys[k] && !snap.keys[k]) { notice(t("needKey", { name: KEY_NAMES[k] || v })); return; }
    wizard.custom = value;
    wizard.step = 3; renderWizard();
  }));
  spec.focus();
}

async function finishWizard() {
  const p = wizard.preset === "custom"
    ? { provider: wizard.custom, decider: "", stt: "" }
    : PRESETS[wizard.preset];
  const stt = p.stt || (wizard.voice ? VOICES[wizard.voice].stt : "");
  const settings = { ...snap.settings, provider: p.provider, decider: p.decider, stt, onboarded: true };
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
  const provider = textInput(s.provider);
  const decider = textInput(s.decider);
  const stt = textInput(s.stt);
  const lang = textInput(s.stt_language, { maxlength: 5 });
  const shortcut = textInput(s.shortcut);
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
  const renderKeys = () => {
    keysBox.innerHTML = "";
    const names = neededKeys({ provider: provider.value, decider: decider.value, stt: stt.value });
    for (const k of names) keysBox.append(keyInput(k));
    keysTitle.classList.toggle("hidden", !names.length);
    keysHelp.classList.toggle("hidden", !names.length);
  };
  for (const i of [provider, decider, stt]) i.addEventListener("change", renderKeys);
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
    field(t("planner"), provider, t("plannerHelp")),
    field(t("decider"), decider, t("deciderHelp")),
    keysTitle, keysHelp, keysBox,
    el("h2", {}, t("voiceSection")),
    field(t("stt"), stt, t("sttHelp")),
    field(t("language"), lang, t("languageHelp")),
    field(t("shortcut"), shortcut, t("shortcutHelp")),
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
        const settings = { ...s, provider: provider.value.trim(), decider: decider.value.trim(), stt: stt.value.trim(),
          stt_language: lang.value.trim(), shortcut: shortcut.value.trim(), speak_replies: speakBox.checked,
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
