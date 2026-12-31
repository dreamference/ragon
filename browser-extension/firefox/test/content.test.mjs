import test from "node:test";
import assert from "node:assert/strict";
import vm from "node:vm";
import { readFileSync } from "node:fs";
import { Bridge } from "../src/bridge.mjs";
import { fakeBrowser, FakeSocket, serverHandshake, subtle, randomHex, until } from "./sim.mjs";

// A tiny fake DOM is enough for the content script's refusals: file inputs, passwords, stale refs.
function load(elements) {
  let listener;
  const els = elements.map((e) => ({
    isConnected: true, tagName: e.tag, getAttribute: (k) => (k === "type" ? e.type ?? null : (e.attrs ?? {})[k] ?? null),
    getBoundingClientRect: () => ({ width: 5, height: 5 }), innerText: e.text ?? "", value: e.value ?? "",
    click() { this.clicked = true; }, dispatchEvent() {}, isContentEditable: false,
  }));
  const ctx = {
    globalThis: null, Event: class {}, WeakRef, getComputedStyle: () => ({ visibility: "visible", display: "block" }),
    document: { querySelectorAll: () => els, body: { innerText: "page text" }, title: "T" }, location: { href: "https://a.test/" },
    browser: { runtime: { id: "me", onMessage: { addListener: (f) => { listener = f; } } } },
  };
  ctx.globalThis = ctx;
  vm.runInNewContext(readFileSync(new URL("../src/content.js", import.meta.url), "utf8"), ctx);
  const call = (msg, id = "me") => listener(msg, { id });
  return { els, call, ctx };
}

test("snapshot never reads a password field", async () => {
  const { call } = load([{ tag: "INPUT", type: "password", value: "hunter2", text: "hunter2" }, { tag: "BUTTON", text: "Go" }]);
  const s = await call({ ragon: "snapshot" });
  assert.equal(JSON.stringify(s).includes("hunter2"), false);
  assert.deepEqual(JSON.parse(JSON.stringify(s.elements.map((e) => [e.kind, e.name]))), [["password", ""], ["button", "Go"]]);
});

test("file inputs are not clicked, passwords are not typed", async () => {
  const { call, els } = load([{ tag: "INPUT", type: "file" }, { tag: "INPUT", type: "password" }, { tag: "INPUT", type: "text" }]);
  await call({ ragon: "snapshot" });
  await assert.rejects(call({ ragon: "click", ref: "e1" }), /file inputs/);
  await assert.rejects(call({ ragon: "type", ref: "e2", text: "x" }), /secret fields/);
  await call({ ragon: "type", ref: "e3", text: "hello" });
  assert.equal(els[2].value, "hello"); assert.equal(els[0].clicked, undefined);
});

test("a ref from before the last snapshot or an unknown ref is refused", async () => {
  const { call } = load([{ tag: "BUTTON", text: "A" }]);
  await assert.rejects(call({ ragon: "click", ref: "e1" }), /stale/);
  await call({ ragon: "snapshot" });
  await assert.rejects(call({ ragon: "click", ref: "e9" }), /stale/);
});

test("only the latest snapshot supplies usable refs", async () => {
  const { call, els } = load([{ tag: "BUTTON", text: "Preview" }]);
  const first = await call({ ragon: "snapshot" });
  const latest = await call({ ragon: "snapshot" });

  await assert.rejects(call({ ragon: "click", ref: first.elements[0].ref }), /stale/);

  await call({ ragon: "click", ref: latest.elements[0].ref });
  assert.equal(els[0].clicked, true);
});

for (const [how, args] of [["navigate", "https://b.test/"], ["reload", "https://a.test/"]]) {
  test(`a ref from the document before a ${how} cannot click the new document`, async () => {
    const token = "ab".repeat(32);
    const api = fakeBrowser();
    let page = load([{ tag: "BUTTON", text: "Cancel" }, { tag: "BUTTON", text: "Preview" }]);
    api.pageAnswer = (m) => page.call(m);
    const bridge = new Bridge({ api, WebSocketImpl: FakeSocket, subtle, randomHex });
    bridge.connect(`rgx1.40111.${token}`);
    const sock = FakeSocket.last;
    await serverHandshake(sock, token);
    let id = 0;
    const ask = async (cmd, a = {}) => {
      const n = sock.out.length;
      sock.deliver(JSON.stringify({ id: ++id, thread: "t1", cmd, args: a }));
      await until(() => sock.out.length > n);
      return JSON.parse(sock.out.at(-1));
    };
    const tab = (await ask("open_scope", { url: "https://a.test/" })).result.tabs[0];
    const first = (await ask("snapshot", { tab })).result.elements;

    await ask("navigate", { tab, url: args });
    page = load([{ tag: "BUTTON", text: "Delete" }, { tag: "BUTTON", text: "Buy" }]);
    const latest = (await ask("snapshot", { tab })).result.elements;

    for (const old of first) {
      const reply = await ask("click", { tab, ref: old.ref });
      assert.equal(reply.ok, false, old.ref);
      assert.match(reply.error, /stale/);
    }
    assert.ok(page.els.every((e) => e.clicked === undefined));
    assert.equal((await ask("click", { tab, ref: latest[1].ref })).ok, true);
    assert.equal(page.els[1].clicked, true);
  });
}

test("messages from another sender are ignored", () => {
  const { call } = load([]);
  assert.equal(call({ ragon: "snapshot" }, "someone-else"), undefined);
});

test("card, one-time-code and password-manager fields are masked and never typed into, whatever their type", async () => {
  const secrets = [
    { tag: "INPUT", type: "text", value: "4111111111111111", attrs: { autocomplete: "cc-number" } },
    { tag: "INPUT", type: "text", value: "123", attrs: { name: "cvv" } },
    { tag: "INPUT", type: "text", value: "123456", attrs: { autocomplete: "one-time-code" } },
    { tag: "INPUT", type: "text", value: "12/30", attrs: { id: "card-expiry" } },
    { tag: "INPUT", type: "text", value: "pw", attrs: { autocomplete: "current-password" } },
    { tag: "INPUT", type: "text", value: "x", attrs: { placeholder: "Security code" } },
  ];
  const { call, els } = load(secrets);
  const s = JSON.parse(JSON.stringify(await call({ ragon: "snapshot" })));
  const dump = JSON.stringify(s);
  for (const v of ["4111111111111111", "123456", "12/30", '"123"']) assert.equal(dump.includes(v), false, v);
  assert.ok(s.elements.every((e) => e.secret === true && e.name === ""));
  for (let i = 1; i <= secrets.length; i++) await assert.rejects(call({ ragon: "type", ref: "e" + i, text: "9" }), /secret fields/);
  assert.ok(els.every((e) => e.value !== "9"));
});

test("the value of an ordinary text field is never read into the snapshot", async () => {
  const { call } = load([{ tag: "INPUT", type: "text", value: "my private note", attrs: { placeholder: "Search" } },
    { tag: "INPUT", type: "text", value: "autofilled address line" }, { tag: "INPUT", type: "submit", value: "Pay now" }]);
  const s = JSON.parse(JSON.stringify(await call({ ragon: "snapshot" })));
  assert.equal(JSON.stringify(s).includes("private"), false);
  assert.equal(JSON.stringify(s).includes("autofilled"), false);
  assert.deepEqual(s.elements.map((e) => e.name), ["Search", "", "Pay now"]);
});
