// The panel in a browser on this network (src/remote.rs). Stands in for
// Tauri: every command goes out signed with the key of the link, and what
// happens comes back over a request that waits. Then it loads app.js.
"use strict";

(() => {
  // SHA-256 and HMAC by hand: a browser offers its own only over HTTPS.
  const K = [], H0 = [];
  for (let n = 2; K.length < 64; n++) {
    let prime = true;
    for (let d = 2; d * d <= n; d++) if (n % d === 0) { prime = false; break; }
    if (!prime) continue;
    const frac = (x) => ((x - Math.floor(x)) * 4294967296) | 0;
    if (H0.length < 8) H0.push(frac(Math.sqrt(n)));
    K.push(frac(Math.cbrt(n)));
  }
  function sha256(bytes) {
    const len = bytes.length, all = new Uint8Array(((len + 72) >> 6) << 6);
    all.set(bytes); all[len] = 0x80;
    const view = new DataView(all.buffer);
    view.setUint32(all.length - 8, Math.floor(len / 536870912)); view.setUint32(all.length - 4, (len << 3) >>> 0);
    const h = [...H0], w = new Int32Array(64), r = (x, n) => (x >>> n) | (x << (32 - n));
    for (let o = 0; o < all.length; o += 64) {
      for (let i = 0; i < 64; i++) {
        if (i < 16) { w[i] = view.getInt32(o + i * 4); continue; }
        const a = w[i - 15], b = w[i - 2];
        w[i] = (w[i - 16] + (r(a, 7) ^ r(a, 18) ^ (a >>> 3)) + w[i - 7] + (r(b, 17) ^ r(b, 19) ^ (b >>> 10))) | 0;
      }
      let [a, b, c, d, e, f, g, z] = h;
      for (let i = 0; i < 64; i++) {
        const t1 = (z + (r(e, 6) ^ r(e, 11) ^ r(e, 25)) + ((e & f) ^ (~e & g)) + K[i] + w[i]) | 0;
        const t2 = ((r(a, 2) ^ r(a, 13) ^ r(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
        z = g; g = f; f = e; e = (d + t1) | 0; d = c; c = b; b = a; a = (t1 + t2) | 0;
      }
      [a, b, c, d, e, f, g, z].forEach((v, i) => { h[i] = (h[i] + v) | 0; });
    }
    const out = new Uint8Array(32);
    h.forEach((v, i) => new DataView(out.buffer).setInt32(i * 4, v));
    return out;
  }
  const bytes = (s) => new TextEncoder().encode(s);
  function hmac(key, text) {
    let k = bytes(key);
    if (k.length > 64) k = sha256(k);
    const pad = (x) => { const b = new Uint8Array(64); b.set(k); return b.map((v) => v ^ x); };
    const join = (a, b) => { const c = new Uint8Array(a.length + b.length); c.set(a); c.set(b, a.length); return c; };
    return [...sha256(join(pad(0x5c), sha256(join(pad(0x36), bytes(text)))))].map((v) => v.toString(16).padStart(2, "0")).join("");
  }
  window.freefallHmac = hmac; // for the tests
  // Missing without HTTPS too.
  crypto.randomUUID ??= () => {
    const h = [...crypto.getRandomValues(new Uint8Array(16))].map((v) => v.toString(16).padStart(2, "0")).join("");
    return h.replace(/^(.{8})(.{4})(.{4})(.{4})/, "$1-$2-$3-$4-");
  };

  // The key comes once, after the # of the link, and stays on this device.
  const given = /^#k=([0-9a-f]{32,64})$/.exec(location.hash);
  if (given) {
    localStorage.setItem("remote:key", given[1]);
    history.replaceState(null, "", location.pathname);
  }
  const key = localStorage.getItem("remote:key") || "";
  let sid = "", run = "", count = 0;
  const listeners = {};
  const fire = (name, payload) => { for (const f of listeners[name] || []) f({ payload }); };

  async function hello() {
    const r = await (await fetch("/api/hello", { method: "POST" })).json();
    if (run && r.run !== run) { location.reload(); await new Promise(() => {}); }
    sid = r.sid; run = r.run; count = 0;
  }
  async function ask(cmd, args, again) {
    if (!sid) await hello();
    const body = JSON.stringify(args ?? {}), n = ++count, mine = sid;
    const r = await fetch(`/api/${cmd}`, { method: "POST", body, headers: { "x-sid": mine, "x-n": String(n), "x-mac": hmac(key, `${mine}\n${n}\n${cmd}\n${body}`) } });
    const v = await r.json();
    if (r.status === 401) {
      if (v.error === "sid" && !again) { if (sid === mine) sid = ""; return ask(cmd, args, true); }
      closed("remoteOld");
      throw t("remoteOld");
    }
    if (v.error) throw v.error;
    return v.ok;
  }

  // What only makes sense at the computer does nothing here.
  const QUIET = ["shrink", "speaking", "mirror_chats", "mirror_feed"];
  const invoke = (cmd, args) => (QUIET.includes(cmd) ? Promise.resolve(null) : ask(cmd, args));
  const listen = async (name, f) => { (listeners[name] ??= []).push(f); return () => {}; };
  window.REMOTE = { mirror: null };
  window.__TAURI__ = { core: { invoke }, event: { listen } };

  function closed(why) {
    let page = document.getElementById("closed");
    if (!page) {
      page = document.createElement("div");
      page.id = "closed"; page.className = "closed"; page.setAttribute("role", "alert");
      document.body.append(page);
    }
    page.replaceChildren(Object.assign(document.createElement("strong"), { textContent: "Freefall" }), Object.assign(document.createElement("p"), { textContent: t(why) }));
  }
  const back = () => document.getElementById("closed")?.remove();
  const rest = (ms) => new Promise((r) => setTimeout(r, ms));

  async function follow(seq) {
    for (let wait = 500; ;) {
      try {
        const r = await ask("events", { after: seq });
        back();
        if (r.reset) { location.reload(); return; }
        seq = r.seq; wait = 500;
        for (const e of r.events) if (e.name !== "peer" || e.payload.from !== sid) fire(e.name, e.payload);
      } catch (e) {
        if (e === t("remoteOld")) return;
        closed("remoteLost"); // the computer sleeps, or the wifi changed: it comes back by itself
        await rest(wait); wait = Math.min(wait * 2, 8000);
      }
    }
  }

  async function begin() {
    setLanguage("auto");
    if (!key) { closed("remoteNoKey"); return; }
    let m;
    for (;;) {
      try {
        m = await ask("mirror");
        // Just started: its own panel has not opened its chats yet, and one
        // made up here would take the place of the one in use.
        if (m.chats?.chats?.length) break;
        await rest(500);
      } catch (e) { if (e === t("remoteOld")) return; closed("remoteLost"); await rest(2000); }
    }
    back();
    // The computer's chats, as they are there.
    for (const k of Object.keys(localStorage)) if (k.startsWith("chat")) localStorage.removeItem(k);
    localStorage.setItem("chats", JSON.stringify(m.chats?.chats || []));
    localStorage.setItem("chat:active", m.chats?.active || "");
    for (const [id, html] of Object.entries(m.feeds || {})) { try { localStorage.setItem("chat:" + id, html); } catch { break; } }
    window.REMOTE.mirror = m;
    window.REMOTE.ready = () => {
      if (m.brain?.state) fire("brain", m.brain);
      for (const a of m.asking) fire("agent", a);
      follow(m.seq);
    };
    document.body.append(Object.assign(document.createElement("script"), { src: "app.js" }));
  }
  begin();
})();
