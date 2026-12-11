import { Bridge } from "./bridge.mjs";

const api = globalThis.browser;
const randomHex = (n) => [...crypto.getRandomValues(new Uint8Array(n))].map((b) => b.toString(16).padStart(2, "0")).join("");
let status = "idle";
const bridge = new Bridge({
  api, WebSocketImpl: WebSocket, subtle: crypto.subtle, randomHex,
  onState: (s) => { status = s; },
});

// Only the extension's own popup may drive the pairing (sender.id is the extension itself;
// pages and other extensions cannot reach this listener).
api.runtime.onMessage.addListener((msg, sender) => {
  if (sender.id !== api.runtime.id || sender.tab !== undefined) return undefined;
  if (msg?.ragonPopup === "connect") return Promise.resolve({ ok: bridge.connect(msg.code), status });
  if (msg?.ragonPopup === "disconnect") { bridge.disconnect(); return Promise.resolve({ ok: true, status }); }
  if (msg?.ragonPopup === "status") return Promise.resolve({ ok: true, status });
  return undefined;
});
// The pairing code is never stored: a browser restart needs a fresh pairing.
