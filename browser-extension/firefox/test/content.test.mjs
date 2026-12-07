import test from "node:test";
import assert from "node:assert/strict";
import vm from "node:vm";
import { readFileSync } from "node:fs";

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
  await assert.rejects(call({ ragon: "type", ref: "e2", text: "x" }), /password/);
  await call({ ragon: "type", ref: "e3", text: "hello" });
  assert.equal(els[2].value, "hello"); assert.equal(els[0].clicked, undefined);
});

test("a ref from before the last snapshot or an unknown ref is refused", async () => {
  const { call } = load([{ tag: "BUTTON", text: "A" }]);
  await assert.rejects(call({ ragon: "click", ref: "e1" }), /stale/);
  await call({ ragon: "snapshot" });
  await assert.rejects(call({ ragon: "click", ref: "e9" }), /stale/);
});

test("messages from another sender are ignored", () => {
  const { call } = load([]);
  assert.equal(call({ ragon: "snapshot" }, "someone-else"), undefined);
});
