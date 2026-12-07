// Injected on demand into an agent tab only (never declared in the manifest, so it never runs
// in the user's own tabs). It answers its own extension's messages and nothing a page sends.
(() => {
  "use strict";
  const api = globalThis.browser;
  if (globalThis.__ragonBridgeLoaded) return;
  globalThis.__ragonBridgeLoaded = true;
  const MAX_TEXT = 200000, MAX_ELEMENTS = 500;
  let refs = new Map();

  const INTERACTIVE = "a[href],button,input,select,textarea,summary,[role=button],[role=link],[role=checkbox],[role=tab],[role=menuitem]";
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    if (r.width === 0 && r.height === 0) return false;
    const s = getComputedStyle(el);
    return s.visibility !== "hidden" && s.display !== "none";
  };
  const nameOf = (el) =>
    (el.getAttribute("aria-label") || el.getAttribute("title") || el.getAttribute("placeholder") ||
      el.innerText || el.value || "").toString().trim().replace(/\s+/g, " ").slice(0, 200);
  const kind = (el) => (el.tagName === "INPUT" ? (el.getAttribute("type") || "text").toLowerCase() : el.tagName.toLowerCase());

  function snapshot() {
    refs = new Map();
    const elements = [];
    let n = 0;
    for (const el of document.querySelectorAll(INTERACTIVE)) {
      if (elements.length >= MAX_ELEMENTS) break;
      if (!visible(el)) continue;
      const ref = "e" + (++n);
      refs.set(ref, new WeakRef(el));
      const k = kind(el);
      // a password field is described, never read
      elements.push({ ref, kind: k, name: k === "password" ? "" : nameOf(el) });
    }
    const text = (document.body?.innerText ?? "").slice(0, MAX_TEXT);
    return { url: location.href, title: document.title, text, elements };
  }

  function target(ref) {
    const el = refs.get(ref)?.deref();
    if (!el || !el.isConnected) throw new Error("stale ref: take a new snapshot");
    return el;
  }

  function click(ref) {
    const el = target(ref);
    if (kind(el) === "file") throw new Error("file inputs are not automated");
    el.click();
    return {};
  }

  function type(ref, text) {
    const el = target(ref);
    const k = kind(el);
    if (k === "password" || k === "file" || k === "hidden") throw new Error(`${k} fields are not typed into`);
    if (!(el.tagName === "TEXTAREA" || el.tagName === "INPUT" || el.isContentEditable)) throw new Error("not a text field");
    if (el.isContentEditable) el.textContent = text; else el.value = text;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return {};
  }

  api.runtime.onMessage.addListener((msg, sender) => {
    if (sender.id !== api.runtime.id || msg?.ragon === undefined) return undefined;
    try {
      if (msg.ragon === "snapshot") return Promise.resolve(snapshot());
      if (msg.ragon === "click") return Promise.resolve(click(msg.ref));
      if (msg.ragon === "type") return Promise.resolve(type(msg.ref, String(msg.text ?? "")));
    } catch (e) {
      return Promise.reject(e);
    }
    return Promise.reject(new Error("unknown message"));
  });
})();
