// The popup's own two buttons: the shipped popup.html and popup.js against the shipped background script. Stood in
// for are Firefox's message channel between the two, its windows, and the server at the far end of the socket.
import test, { after } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import { fakeBrowser, FakeSocket, serverHandshake, settle } from "./sim.mjs";

const POPUP = new URL("../popup/", import.meta.url);
const html = fs.readFileSync(new URL("popup.html", POPUP), "utf8");
const TOKEN = "ab".repeat(32);
const listener = () => { const all = []; return { addListener: (f) => all.push(f), all }; };

const api = fakeBrowser();
const messages = listener();
api.runtime = {
  id: "bridge@ragon", onMessage: messages, onSuspend: listener(), getPlatformInfo: async () => ({}),
  // What the popup sends reaches the background page as the extension's own message, copied on the way.
  sendMessage: async (msg) => structuredClone(await messages.all[0](structuredClone(msg), { id: "bridge@ragon" })),
};
globalThis.browser = api;
globalThis.WebSocket = FakeSocket;
await import("../src/background.mjs");
after(() => api.runtime.onSuspend.all.forEach((f) => f()));

/** Opens the popup: the page's elements by the ids popup.html gives them, and its own script run on them. */
async function openPopup() {
  assert.match(html, /<script src="popup\.js"><\/script>/);
  const els = {};
  for (const [, tag, id, text] of html.matchAll(/<(\w+) id="(\w+)"[^>]*>([^<]*)/g)) {
    const on = {};
    els[id] = { tag, value: "", textContent: text, addEventListener: (type, f) => { on[type] = f; }, click: async () => { on.click?.(); await settle(); } };
  }
  const document = { getElementById: (id) => els[id] ?? null };
  vm.runInNewContext(fs.readFileSync(new URL("popup.js", POPUP), "utf8"), { browser: api, document });
  await settle();
  /** The button a person reads `label` on. */
  const button = (label) => {
    const found = Object.values(els).filter((el) => el.tag === "button" && el.textContent === label);
    assert.equal(found.length, 1, `button ${label}`);
    return found[0];
  };
  return { status: () => els.status.textContent, code: els.code, press: (label) => button(label).click() };
}

async function pair() {
  const popup = await openPopup();
  popup.code.value = `rgx1.40111.${TOKEN}`;
  await popup.press("Connect");
  const sock = FakeSocket.last;
  assert.ok((await serverHandshake(sock, TOKEN)).ok);
  return { popup, sock };
}
const ask = async (sock, frame) => { const n = sock.out.length; sock.deliver(JSON.stringify(frame)); await settle(); await settle(); return sock.out.slice(n).map((text) => JSON.parse(text)); };

test("Connect pairs with the pasted code, clears it from the field, and a popup opened later says so", async () => {
  FakeSocket.last = null;
  const { popup, sock } = await pair();
  assert.equal(sock.url, "ws://127.0.0.1:40111/ragon-ext");
  assert.equal(popup.code.value, "");
  assert.equal((await openPopup()).status(), "connected");
  await (await openPopup()).press("Disconnect");
});

test("Connect says that a wrong code was refused, and opens no connection", async () => {
  FakeSocket.last = null;
  const popup = await openPopup();
  popup.code.value = "rgx1.80.nope";
  await popup.press("Connect");
  assert.equal(popup.status(), "refused: bad pairing code");
  assert.equal(FakeSocket.last, null);
});

test("Disconnect closes the connection and the agent's window, and forgets the pairing (#3596)", async () => {
  const { sock } = await pair();
  const [opened] = await ask(sock, { id: 1, thread: "a", cmd: "open_scope" });
  assert.ok(opened.ok, JSON.stringify(opened));
  assert.equal(api.tabsMap.size, 1);
  const popup = await openPopup();
  assert.equal(popup.status(), "connected");
  assert.equal(sock.closed, false);

  await popup.press("Disconnect");
  assert.equal(sock.closed, true);
  assert.equal(popup.status(), "idle");
  assert.equal(api.tabsMap.size, 0);

  // Forgotten: the old server's challenge gets no proof of the secret, its commands no answer, and neither a
  // popup opened again nor its Connect without a code brings the link back.
  assert.deepEqual(await ask(sock, { type: "challenge", v: 1, nonce: "00".repeat(16) }), []);
  assert.deepEqual(await ask(sock, { id: 2, thread: "a", cmd: "open_scope" }), []);
  const again = await openPopup();
  assert.equal(again.status(), "idle");
  await again.press("Connect");
  assert.equal(again.status(), "refused: bad pairing code");
  assert.equal(FakeSocket.last, sock);
  assert.equal(api.tabsMap.size, 0);
});
