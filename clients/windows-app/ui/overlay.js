"use strict";
const c = document.getElementById("c");
const what = document.getElementById("what");
const time = document.getElementById("time");
const MOODS = ["idle", "listen", "think", "work", "pause", "error", "done"];
let hideTimer, clock;

function look(mood, words) {
  // Taken off and put back, so the same move plays again.
  c.classList.remove(...MOODS);
  void c.offsetWidth;
  c.classList.add(mood, "on");
  what.textContent = words || "";
  clearTimeout(hideTimer);
  clearInterval(clock);
  time.textContent = "";
  if (mood === "think" || mood === "work") {
    const tick = () => {
      const s = Math.max(0, Math.floor((Date.now() - Number(localStorage.getItem("since"))) / 1000));
      time.textContent = s < 36000 ? `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}` : "";
    };
    tick();
    clock = setInterval(tick, 1000);
  } else if (mood === "done" || mood === "error") hideTimer = setTimeout(() => look("idle"), 3000);
  else if (mood === "idle") hideTimer = setTimeout(() => c.classList.remove("on"), 2500);
}
function place(x, y) {
  c.style.transform = `translate(${x}px, ${y}px)`;
  c.classList.toggle("left", x > innerWidth - 370);
  c.classList.toggle("up", y > innerHeight - 90);
}
// {state, x, y, text, line}: `x` only when it moves.
window.__TAURI__.event.listen("companion", ({ payload: p }) => {
  LANG = localStorage.getItem("lang") || "en"; // the panel's language, kept by its page
  if (p.state === "off") { clearTimeout(hideTimer); clearInterval(clock); c.classList.remove("on"); return; }
  if (p.x != null) place(p.x, p.y);
  look(p.state, p.line ? inWords(p.line) : p.text ? p.text.slice(0, 80) : t(`mood_${p.state}`));
});

// The newest words, when they are too many for the caption.
const heard = document.getElementById("heard");
let heardTimer;
window.__TAURI__.event.listen("heard", (ev) => {
  const text = ev.payload;
  clearTimeout(heardTimer);
  if (!text) { heard.classList.remove("on"); return; }
  heard.textContent = text.length > 240 ? `…${text.slice(-240).replace(/^\S*\s/, "")}` : text;
  heard.classList.add("on");
  heardTimer = setTimeout(() => heard.classList.remove("on"), 5000);
});

// ---------- drawings ----------
// {shape, points: [[x, y], ...] in CSS pixels, text, n, id, color, width, keep, straight}
const ink = document.getElementById("ink");
const NAMES = { red: "#e0202f", orange: "#ff7a59", yellow: "#ffc857", green: "#1f9d6a", mint: "#5ad6a0", teal: "#1aa3a3", cyan: "#26b8e0", blue: "#2f6bff", indigo: "#4b46d6", purple: "#6b55d9", pink: "#e8509a", brown: "#8a5a3a", gray: "#7b7590", white: "#ffffff", black: "#14101f" };
const FADE_MS = 6000, READ_MS = 12000, MAX_SHOWN = 24;
let shown = []; // {id, keep, nodes, box, timer}

function drop(d) {
  clearTimeout(d.timer);
  shown = shown.filter((o) => o !== d);
  for (const n of d.nodes) { n.classList.add("off"); setTimeout(() => n.remove(), 450); }
}
function svg(tag, attrs) {
  const n = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
  return n;
}
function smooth(p) {
  if (p.length < 3) return `M${p.map((q) => q.join(" ")).join("L")}`;
  let d = `M${p[0].join(" ")}`;
  for (let i = 1; i < p.length - 1; i++) {
    const mid = [(p[i][0] + p[i + 1][0]) / 2, (p[i][1] + p[i + 1][1]) / 2];
    d += `Q${p[i].join(" ")} ${mid.join(" ")}`;
  }
  return `${d}L${p[p.length - 1].join(" ")}`;
}
function arrow([a, b], straight) {
  const dx = b[0] - a[0], dy = b[1] - a[1], bend = straight ? 0 : 0.18;
  const c = [(a[0] + b[0]) / 2 - dy * bend, (a[1] + b[1]) / 2 + dx * bend];
  const ang = Math.atan2(b[1] - c[1], b[0] - c[0]), head = 13;
  const wing = (t) => `${b[0] - head * Math.cos(ang + t)} ${b[1] - head * Math.sin(ang + t)}`;
  return `M${a.join(" ")}Q${c.join(" ")} ${b.join(" ")}M${wing(0.5)}L${b.join(" ")}L${wing(-0.5)}`;
}
function outline(d) {
  const [a, b] = d.points;
  const x = Math.min(a[0], b?.[0] ?? a[0]), y = Math.min(a[1], b?.[1] ?? a[1]);
  const w = Math.abs((b?.[0] ?? a[0]) - a[0]), h = Math.abs((b?.[1] ?? a[1]) - a[1]);
  switch (d.shape) {
    case "box": case "highlight": {
      const r = Math.min(6, w / 2, h / 2);
      return `M${x + r} ${y}h${w - 2 * r}a${r} ${r} 0 0 1 ${r} ${r}v${h - 2 * r}a${r} ${r} 0 0 1 ${-r} ${r}h${2 * r - w}a${r} ${r} 0 0 1 ${-r} ${-r}v${2 * r - h}a${r} ${r} 0 0 1 ${r} ${-r}`;
    }
    case "ellipse": return `M${x} ${y + h / 2}a${w / 2} ${h / 2} 0 1 1 ${w} 0a${w / 2} ${h / 2} 0 1 1 ${-w} 0`;
    case "step": return d.points.length < 2 ? "" : outline({ ...d, shape: "box" });
    case "circle": return `M${a[0] - w} ${a[1]}a${w} ${w} 0 1 1 ${2 * w} 0a${w} ${w} 0 1 1 ${-2 * w} 0`;
    case "line": return `M${a.join(" ")}L${b.join(" ")}`;
    case "arrow": return arrow(d.points, d.straight);
    case "stroke": case "pen": case "marker": return smooth(d.points);
    default: return null;
  }
}
function tag(text, x, y, cls, color) {
  const n = document.createElement("div");
  n.className = `tag ${cls}`;
  n.textContent = text;
  n.style.background = color;
  if (["#ffffff", "#ffc857", "#5ad6a0"].includes(color)) n.style.color = "#14101f";
  document.body.append(n);
  // Inside the screen, whatever the point.
  const left = Math.max(4, Math.min(x, innerWidth - n.offsetWidth - 4));
  let top = Math.max(4, Math.min(y, innerHeight - n.offsetHeight - 4));
  // Never over another label: move down past it.
  for (const o of [...document.querySelectorAll(".tag:not(.off)")].sort((p, q) => p.offsetTop - q.offsetTop)) {
    if (o !== n && left < o.offsetLeft + o.offsetWidth && left + n.offsetWidth > o.offsetLeft && top < o.offsetTop + o.offsetHeight && top + n.offsetHeight > o.offsetTop) top = o.offsetTop + o.offsetHeight + 3;
  }
  n.style.left = `${left}px`;
  n.style.top = `${Math.min(top, innerHeight - n.offsetHeight - 4)}px`;
  return n;
}
function paint(d) {
  if (d.shape === "clear") { for (const o of [...shown]) drop(o); return; }
  if (d.shape === "erase") {
    for (const o of [...shown]) {
      const hit = d.id ? o.id === d.id
        : d.points.length === 2 && o.box[0] < d.points[1][0] && o.box[2] > d.points[0][0] && o.box[1] < d.points[1][1] && o.box[3] > d.points[0][1];
      if (hit) drop(o);
    }
    return;
  }
  if (!d.points.length) return;
  if (d.id) for (const o of shown.filter((o) => o.id === d.id)) drop(o);
  if (shown.length >= MAX_SHOWN) drop(shown.find((o) => !o.keep) || shown[0]);
  const color = d.color?.startsWith("#") ? d.color : NAMES[d.color] || "#0b58bf";
  const xs = d.points.map((p) => p[0]), ys = d.points.map((p) => p[1]);
  const box = [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
  const nodes = [];
  const path = outline(d);
  if (path) {
    const g = svg("g", {});
    const marker = d.shape === "marker";
    if (d.shape === "highlight") g.append(svg("path", { d: path, fill: color, "fill-opacity": 0.22 }));
    g.append(svg("path", { d: path, class: "stroke draw", pathLength: 1, stroke: color, "stroke-width": d.width || (marker ? 16 : 3.5), "stroke-opacity": marker ? 0.45 : 1 }));
    ink.append(g);
    nodes.push(g);
    if (d.text && d.shape !== "step") {
      const r = d.shape === "circle" ? box[2] - box[0] : 0;
      const at = d.shape === "arrow" ? [d.points[0][0] + (d.points[1][0] > d.points[0][0] ? -14 : 14), d.points[0][1] + (d.points[1][1] > d.points[0][1] ? -34 : 8)] : [d.points[0][0] - r, box[1] - r - 32];
      nodes.push(tag(d.text, at[0], at[1] < 4 ? box[3] + r + 6 : at[1], "", color));
    }
  }
  if (d.shape === "step") {
    // Left of the corner, so what it points at stays readable.
    const badge = tag(`${d.n}${d.text ? `  ${d.text}` : ""}`, box[0], box[1] - 13, "badge", color);
    badge.style.left = `${Math.max(4, box[0] - badge.offsetWidth - 4)}px`;
    nodes.push(badge);
  } else if (!path) {
    nodes.push(tag(d.text, box[0], box[1], { card: "card", text: "plain" }[d.shape] || "", color));
  }
  const o = { id: d.id, keep: d.keep, nodes, box };
  if (!d.keep) o.timer = setTimeout(() => drop(o), d.text ? READ_MS : FADE_MS);
  shown.push(o);
}
window.__TAURI__.event.listen("draw", (ev) => paint(ev.payload));
