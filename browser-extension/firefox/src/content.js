// Injected on demand into an agent tab only (never declared in the manifest, so it never runs
// in the user's own tabs). It answers its own extension's messages and nothing a page sends.
(() => {
  "use strict";
  const api = globalThis.browser;
  if (globalThis.__ragonBridgeLoaded) return;
  globalThis.__ragonBridgeLoaded = true;
  const MAX_TEXT = 200000, MAX_ELEMENTS = 500;
  let refs = new Map();
  let nextRef = 0;

  const INTERACTIVE = "a[href],button,input,select,textarea,summary,[role=button],[role=link],[role=checkbox],[role=tab],[role=menuitem]";
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    if (r.width === 0 && r.height === 0) return false;
    const s = getComputedStyle(el);
    return s.visibility !== "hidden" && s.display !== "none";
  };
  const kind0 = (el) => (el.tagName === "INPUT" ? (el.getAttribute("type") || "text").toLowerCase() : el.tagName.toLowerCase());
  // A value is read only from a button-like input (its value is its label); never from a field
  // a person types into, whatever it holds (autofill can put a card number in a text input).
  const nameOf = (el) =>
    (el.getAttribute("aria-label") || el.getAttribute("title") || el.getAttribute("placeholder") ||
      (el.tagName === "INPUT" ? (["submit", "button", "reset"].includes(kind0(el)) ? el.value : "") : el.innerText) ||
      "").toString().trim().replace(/\s+/g, " ").slice(0, 200);
  // Secret fields (spec D5): passwords, one-time codes, card number, expiry and CVC. Described,
  // never read, never typed into. Judged by type, autocomplete token, and name, id or label words.
  const SECRET_TOKEN = /(^|\s)(cc-[a-z-]+|one-time-code|current-password|new-password)(\s|$)/i;
  const SECRET_WORDS = /card|cvc|cvv|csc|security[-_ ]?code|otp|one[-_ ]?time|passcode|passwd|password|pin\b|expir/i;
  const secret = (el) => {
    if (kind0(el) === "password") return true;
    if (SECRET_TOKEN.test(el.getAttribute("autocomplete") || "")) return true;
    return ["name", "id", "aria-label", "placeholder"].some((a) => SECRET_WORDS.test(el.getAttribute(a) || ""));
  };
  const kind = (el) => (el.tagName === "INPUT" ? (el.getAttribute("type") || "text").toLowerCase() : el.tagName.toLowerCase());

  // The background script names the last number it has seen, so that a new document does not
  // hand out the refs of the one before it. It only ever raises the count.
  function snapshot(after) {
    refs = new Map();
    if (Number.isSafeInteger(after) && after > nextRef) nextRef = after;
    const elements = [];
    for (const el of document.querySelectorAll(INTERACTIVE)) {
      if (elements.length >= MAX_ELEMENTS) break;
      if (!visible(el)) continue;
      const ref = "e" + (++nextRef);
      refs.set(ref, new WeakRef(el));
      const k = kind(el);
      // a secret field is described, never read
      const hidden = secret(el);
      elements.push({ ref, kind: k, name: hidden ? "" : nameOf(el), ...(hidden ? { secret: true } : {}) });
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
    if (secret(el)) throw new Error("secret fields are not typed into");
    if (k === "file" || k === "hidden") throw new Error(`${k} fields are not typed into`);
    if (!(el.tagName === "TEXTAREA" || el.tagName === "INPUT" || el.isContentEditable)) throw new Error("not a text field");
    if (el.isContentEditable) el.textContent = text; else el.value = text;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return {};
  }

  api.runtime.onMessage.addListener((msg, sender) => {
    if (sender.id !== api.runtime.id || msg?.ragon === undefined) return undefined;
    try {
      if (msg.ragon === "snapshot") return Promise.resolve(snapshot(msg.after));
      if (msg.ragon === "click") return Promise.resolve(click(msg.ref));
      if (msg.ragon === "type") return Promise.resolve(type(msg.ref, String(msg.text ?? "")));
    } catch (e) {
      return Promise.reject(e);
    }
    return Promise.reject(new Error("unknown message"));
  });
})();
