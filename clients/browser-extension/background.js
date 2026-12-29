// Carries what Freefall asks to the page, and the answer back. It asks nothing
// by itself and talks to nothing but the Freefall installed on this computer.
const HOST = "com.freefall.browser";
let port = null, tries = 0;

function connect() {
  if (port) return;
  port = chrome.runtime.connectNative(HOST);
  const mine = port;
  mine.onMessage.addListener(async (m) => {
    let answer;
    tries = 0;
    try {
      answer = await run(m);
    } catch (e) {
      answer = { error: String(e?.message || e).slice(0, 200) };
    }
    try {
      mine.postMessage({ id: m.id, ...answer });
    } catch {} // the port closed meanwhile
  });
  mine.onDisconnect.addListener(() => {
    void chrome.runtime.lastError; // Freefall is not installed here, or not connected in its settings
    if (port === mine) port = null;
    if (tries++ < 3) setTimeout(connect, 5000); // then the alarm goes on
  });
}

const inPage = async (tabId, func, args) => {
  await chrome.scripting.executeScript({ target: { tabId }, files: ["page.js"] });
  const [r] = await chrome.scripting.executeScript({ target: { tabId }, func, args });
  return r.result;
};

async function run(m) {
  if (m.op === "snapshot") {
    // The page Freefall sees in its window: no other tab is read.
    const tabs = (await chrome.tabs.query({ active: true })).filter((t) => t.url === m.url);
    if (!tabs.length) return { error: "no_tab" };
    const pages = [];
    for (const t of tabs.slice(0, 4)) {
      pages.push({ tab: t.id, ...(await inPage(t.id, () => globalThis.freefallPage.snapshot(), [])) });
    }
    return { pages };
  }
  if (m.op === "press" || m.op === "set") {
    return await inPage(m.tab, (op, page, ref, text, replace) => globalThis.freefallPage[op](page, ref, text, replace),
      [m.op, m.page, m.ref, m.text ?? "", m.replace ?? false]);
  }
  return { error: "unknown_op" };
}

chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
chrome.alarms.create("connect", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(connect);
connect();
