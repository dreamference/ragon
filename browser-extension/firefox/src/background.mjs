import { Bridge } from "./bridge.mjs";

const api = globalThis.browser;
const randomHex = (n) => [...crypto.getRandomValues(new Uint8Array(n))].map((b) => b.toString(16).padStart(2, "0")).join("");
// Firefox ends an idle background page after 30 seconds, and the open socket does not count as
// activity. A call into the extension API does, so a paired bridge makes a harmless one.
const KEEP_AWAKE_MS = 10_000;
let awake;
let status = "idle";
const bridge = new Bridge({
  api, WebSocketImpl: WebSocket, subtle: crypto.subtle, randomHex,
  onState: (s) => {
    status = s;
    clearInterval(awake);
    if (s === "connected") awake = setInterval(() => { api.runtime.getPlatformInfo().catch(() => {}); }, KEEP_AWAKE_MS);
  },
});
// If the page is ended all the same, the link goes with it: leave no agent window behind.
api.runtime.onSuspend.addListener(() => bridge.disconnect());

// Only the extension's own popup may drive the pairing (sender.id is the extension itself;
// pages and other extensions cannot reach this listener).
api.runtime.onMessage.addListener((msg, sender) => {
  if (sender.id !== api.runtime.id || sender.tab !== undefined) return undefined;
  if (msg?.ragonPopup === "connect") {
    const ok = bridge.connect(msg.code);
    return Promise.resolve({ ok, status: ok ? status : "refused: bad pairing code" });
  }
  if (msg?.ragonPopup === "disconnect") { bridge.disconnect(); return Promise.resolve({ ok: true, status }); }
  if (msg?.ragonPopup === "status") return Promise.resolve({ ok: true, status });
  return undefined;
});
// The pairing code is never stored: a browser restart needs a fresh pairing.
