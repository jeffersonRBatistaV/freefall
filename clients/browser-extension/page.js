// Runs in the page, apart from the page's own scripts. Reads what is on
// screen and does one thing at a time to one element.
globalThis.freefallPage ??= (() => {
  const MAX = 800, REST = 200, TEXT = 200;
  const page = [...crypto.getRandomValues(new Uint32Array(4))].map((n) => n.toString(16)).join("-"); // another document gets another one: old references die with it
  const refs = new Map(), ids = new WeakMap();
  let next = 1;
  const refOf = (el) => {
    if (!ids.has(el)) ids.set(el, next++);
    refs.set(ids.get(el), new WeakRef(el));
    return ids.get(el);
  };
  const clean = (s) => (s || "").replace(/\s+/g, " ").trim().slice(0, TEXT);
  const tag = (el) => el.localName;
  const FIELDS = new Set(["text", "search", "email", "tel", "url", "number", "date", "time", "month", "week", "datetime-local"]);
  const ARIA = {
    button: "button", link: "link", checkbox: "checkbox", switch: "checkbox", radio: "radio", tab: "tab", menuitem: "menuitem",
    menuitemcheckbox: "menuitem", menuitemradio: "menuitem", option: "row", treeitem: "row", combobox: "combobox",
    textbox: "field", searchbox: "field", spinbutton: "field", slider: "slider",
  };
  const isPassword = (el) => tag(el) === "input" && (el.type === "password" || /password|one-time-code|cc-/.test(el.autocomplete || ""));

  function role(el) {
    if (isPassword(el)) return "password";
    const aria = ARIA[(el.getAttribute("role") || "").split(" ")[0]];
    const t = tag(el);
    if (t === "select") return el.multiple || el.size > 1 ? null : "combobox";
    if (t === "option") return el.closest("select")?.size > 1 || el.closest("select")?.multiple ? "row" : null;
    if (t === "input") {
      if (el.type === "checkbox" || el.type === "radio") return aria || el.type;
      if (el.type === "range") return "slider";
      if (["button", "submit", "reset", "image", "file", "color"].includes(el.type)) return "button";
      return FIELDS.has(el.type) ? aria || "field" : null;
    }
    if (aria) return aria;
    if (t === "textarea" || (el.isContentEditable && !el.parentElement?.isContentEditable)) return "field";
    if (t === "button" || t === "summary") return "button";
    if (t === "a" && el.href) return "link";
    return null;
  }

  function name(el) {
    const by = (el.getAttribute("aria-labelledby") || "").split(/\s+/).filter(Boolean)
      .map((id) => el.getRootNode().getElementById?.(id)?.textContent).filter(Boolean).join(" ");
    if (by) return clean(by);
    const own = el.getAttribute("aria-label");
    if (own) return clean(own);
    if (el.labels?.length) {
      // "Origen Bogotá Lima Quito": a label around a list holds its options.
      return clean([...el.labels].map((l) => {
        const c = l.cloneNode(true);
        c.querySelectorAll("select,textarea,input,button,script,style").forEach((x) => x.remove());
        return c.textContent;
      }).join(" "));
    }
    if (tag(el) === "input" && ["button", "submit", "reset"].includes(el.type)) return clean(el.value || el.type);
    if (/^(input|select|textarea)$/.test(tag(el)) || (el.isContentEditable && role(el) === "field")) return clean(el.title || el.getAttribute("aria-placeholder"));
    return clean(el.innerText) || clean(el.querySelector("img[alt],[aria-label],svg title")?.getAttribute?.("alt")
      || el.querySelector("[aria-label]")?.getAttribute("aria-label") || el.querySelector("svg title")?.textContent || el.title);
  }

  function value(el, r) {
    if (r === "password") return null;
    if (r === "checkbox" || r === "radio") {
      const on = tag(el) === "input" ? el.checked : el.getAttribute("aria-checked") === "true";
      return on ? "on" : "off";
    }
    if (r === "tab" || r === "row") return (el.selected ?? (el.getAttribute("aria-selected") === "true")) ? "selected" : null;
    if (tag(el) === "select") return clean(el.selectedOptions[0]?.label);
    if (/^(input|textarea)$/.test(tag(el)) && r !== "button") return el.value.slice(0, TEXT);
    if (el.isContentEditable) return el.innerText.slice(0, TEXT).trimEnd();
    if (r === "slider") return el.getAttribute("aria-valuenow");
    return null;
  }

  const under = (a, b) => { // through shadow roots
    for (let n = b; n; n = n.parentNode || n.host) if (n === a) return true;
    return false;
  };

  function snapshot() {
    refs.clear();
    const nodes = [], rest = []; // rest: scrolled out of view, up or down
    let partial = false, more = false;
    const clips = []; // the boxes around that cut what does not fit in them
    const see = (el, dx, dy, view, r) => {
      const b = el.getBoundingClientRect();
      if (b.width < 2 || b.height < 2) return null;
      const x = b.x + b.width / 2, y = b.y + b.height / 2;
      let away = false;
      for (const c of clips) {
        if (c.view !== view || (y >= c.top && y < c.bottom && x >= c.left && x < c.right)) continue;
        // Scrolling the panel brings it; a closed menu or another slide it does not.
        if (!c.scrolls || x < c.left || x >= c.right) return null;
        away = true;
      }
      if (x < 0 || x >= view.innerWidth) return null;
      if (y < 0 || y >= view.innerHeight) {
        // Only what scrolling the page itself brings, not what is parked outside it.
        const top = document.scrollingElement?.scrollTop ?? 0, height = document.scrollingElement?.scrollHeight ?? 0;
        if (!away && (y + top < 0 || y + top >= height)) return null;
        away = true;
      }
      if (away) {
        if (view !== window || r === "password") return null;
        const at = [b.x, b.y, b.width, b.height].map(Math.round);
        at.off = true;
        return at;
      }
      if (r !== "text") {
        const hit = el.getRootNode().elementFromPoint?.(x, y);
        // Under something else ("accept cookies"): pressing it would press that.
        if (hit && !under(el, hit) && !under(hit, el) && ![...(el.labels || [])].some((l) => under(l, hit))) return null;
      }
      return [b.x + dx, b.y + dy, b.width, b.height].map(Math.round);
    };
    const add = (el, r, rect, dialog, extra) => {
      if (rect.off && rest.length >= REST) { more = true; return; }
      (rect.off ? rest : nodes).push({ ref: refOf(el), role: r, rect, dialog, ...extra, ...(rect.off && { off: true }) });
    };
    const plain = (el) => ![...el.querySelectorAll("*")].some((c) => role(c) || c.shadowRoot || tag(c) === "iframe" || !/^(inline|none|contents)/.test(getComputedStyle(c).display));
    const clip = (el, view) => {
      if (el === document.body || (el.scrollHeight <= el.clientHeight + 1 && el.scrollWidth <= el.clientWidth + 1)) return null;
      const how = getComputedStyle(el);
      if (how.overflowY === "visible" || how.display === "contents" || how.display === "inline") return null;
      const { top, bottom, left, right } = el.getBoundingClientRect();
      return { view, top, bottom, left, right, scrolls: /auto|scroll/.test(how.overflowY) && el.scrollHeight > el.clientHeight + 1 };
    };
    const walk = (root, dx, dy, view, dialog) => {
      for (const el of root.children) {
        if (nodes.length >= MAX) { partial = true; return; }
        const t = tag(el);
        if (/^(script|style|noscript|template|head)$/.test(t) || el.closest("[aria-hidden=true],[inert]") === el) continue;
        if (!el.checkVisibility({ visibilityProperty: true })) {
          if (getComputedStyle(el).display === "none") continue;
          if (getComputedStyle(el).visibility === "hidden") { walk(el, dx, dy, view, dialog); continue; }
        }
        if (t === "iframe" || t === "frame") {
          const b = el.getBoundingClientRect();
          let inner = null;
          try { inner = el.contentDocument; } catch {}
          if (inner?.body) walk(inner.body, dx + b.x + el.clientLeft, dy + b.y + el.clientTop, el.contentWindow, dialog);
          else if (b.width > 60 && b.height > 40) partial = true; // another site's: only Windows' own reading has it
          continue;
        }
        if (t === "canvas" || t === "embed" || t === "object") {
          const b = el.getBoundingClientRect();
          if (b.width * b.height > view.innerWidth * view.innerHeight * 0.25) partial = true;
        }
        let box = dialog;
        if ((t === "dialog" && el.open) || /^(alert)?dialog$/.test(el.getAttribute("role") || "")) box = clean(el.innerText) || dialog;
        const r = role(el);
        if (r) {
          const rect = see(el, dx, dy, view, r);
          if (rect && r === "password") { add(el, r, rect, null, {}); continue; }
          if (rect) {
            const many = t === "select" ? [...el.options].filter((o) => !o.disabled).map((o) => clean(o.label)) : null;
            add(el, r, rect, box, {
              name: name(el), value: value(el, r), placeholder: clean(el.placeholder) || null,
              enabled: !(el.matches(":disabled") || el.getAttribute("aria-disabled") === "true"),
              focused: el.getRootNode().activeElement === el, options: many?.slice(0, 40), more: many && many.length > 40,
            });
          }
          if (["button", "link", "checkbox", "radio", "tab", "menuitem", "field", "slider"].includes(r) || t === "select") continue;
        } else if (t === "img" && el.alt) {
          const rect = see(el, dx, dy, view, "text");
          if (rect) add(el, "image", rect, box, { name: clean(el.alt), enabled: true });
        } else if ([...el.childNodes].some((n) => n.nodeType === 3 && n.data.trim())) {
          const rect = see(el, dx, dy, view, "text");
          if (rect && t !== "label") add(el, "text", rect, box, { name: plain(el) ? clean(el.innerText) : clean([...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.data).join(" ")), enabled: true });
          if (rect && plain(el)) continue;
        }
        const shadow = globalThis.chrome?.dom?.openOrClosedShadowRoot?.(el) ?? el.shadowRoot;
        const cut = clip(el, view);
        if (cut) clips.push(cut);
        if (shadow) walk(shadow, dx, dy, view, box);
        walk(el, dx, dy, view, box);
        if (cut) clips.pop();
      }
    };
    if (document.body) walk(document.body, 0, 0, window, null);
    return { page, url: location.href, width: innerWidth, height: innerHeight, focused: document.hasFocus(), ready: document.readyState === "complete", partial, more, nodes: [...nodes, ...rest] };
  }

  const get = (p, ref) => {
    const el = p === page ? refs.get(ref)?.deref() : null;
    return el?.isConnected ? el : null;
  };
  const off = (el) => el.matches(":disabled") || el.getAttribute("aria-disabled") === "true";

  // Scroll it into view, if it is not. True: something else is on top of it.
  function bring(el) {
    const covered = () => {
      const b = el.getBoundingClientRect(), hit = el.getRootNode().elementFromPoint?.(b.x + b.width / 2, b.y + b.height / 2);
      return !hit || !(under(el, hit) || under(hit, el) || [...(el.labels || [])].some((l) => under(l, hit)));
    };
    if (!covered()) return false;
    el.scrollIntoView({ block: "center", behavior: "instant" });
    return covered();
  }

  function press(p, ref) {
    const el = get(p, ref);
    if (!el) return { error: "stale_target" };
    if (off(el)) return { error: "element_disabled" };
    if (bring(el)) return { error: "bad_command: something covers it" };
    if (role(el) === "field") el.focus({ preventScroll: true });
    // Not waited for: an alert() it opens holds the page.
    else setTimeout(() => el.click(), 0);
    return { ok: true };
  }

  const same = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();
  function set(p, ref, text, replace) {
    const el = get(p, ref);
    if (!el) return { error: "stale_target" };
    if (isPassword(el)) return { error: "secure" };
    if (off(el)) return { error: "element_disabled" };
    bring(el); // under a list of suggestions it still takes the text
    const tell = (type, more) => el.dispatchEvent(new InputEvent(type, { bubbles: true, composed: true, ...more }));
    if (tag(el) === "select") {
      const all = [...el.options].filter((o) => !o.disabled);
      const starts = all.filter((o) => o.label.trim().toLowerCase().startsWith(text.trim().toLowerCase()));
      const pick = all.find((o) => same(o.label, text)) || (text.trim() && starts.length === 1 ? starts[0] : null);
      if (!pick) return { error: "bad_command: the list has no such option" };
      if (!pick.selected) {
        el.focus({ preventScroll: true });
        pick.selected = true;
        tell("input");
        el.dispatchEvent(new Event("change", { bubbles: true }));
      }
      return el.isConnected && !pick.selected ? { error: "bad_command: the list did not take that text" } : { ok: true };
    }
    if (/[\n\t]/.test(text) && tag(el) !== "textarea") return { error: "unsupported" }; // those are keys here
    if (/^(input|textarea)$/.test(tag(el)) && role(el) !== "slider") {
      if (el.readOnly) return { error: "bad_command: the field is read-only" };
      const whole = replace || ["number", "date", "time", "month", "week", "datetime-local"].includes(el.type);
      const want = whole ? text : el.value + text;
      el.focus({ preventScroll: true });
      // The browser's own setter: a page's framework replaces it on the field and would not notice.
      Object.getOwnPropertyDescriptor(tag(el) === "input" ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype, "value").set.call(el, want);
      tell("input", { inputType: "insertText", data: text });
      el.dispatchEvent(new Event("change", { bubbles: true }));
      return el.isConnected && el.value !== want ? { error: "bad_command: the field did not take that text" } : { ok: true };
    }
    if (el.isContentEditable) {
      el.focus({ preventScroll: true });
      const s = getSelection();
      s.selectAllChildren(el);
      if (replace !== true) s.collapseToEnd();
      return document.execCommand("insertText", false, text) ? { ok: true } : { error: "unsupported" };
    }
    return { error: "unsupported" };
  }
  return { snapshot, press, set };
})();
