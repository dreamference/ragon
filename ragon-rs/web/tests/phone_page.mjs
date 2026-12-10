// Drives the real static/phone.js against a fake DOM and a scripted relay (no network).
// Usage: node phone_page.mjs <path to phone.js>; prints "ok" and exits 0 when every check holds.
import fs from "node:fs";
import vm from "node:vm";
import assert from "node:assert/strict";

const source = fs.readFileSync(process.argv[2], "utf8");
class El {
  constructor() { this.children = []; this.textContent = ""; this.hidden = false; this.disabled = false; this.className = ""; this.value = ""; }
  append(...c) { for (const x of c) { x.parent = this; this.children.push(x); } }
  remove() { if (this.parent) this.parent.children = this.parent.children.filter((x) => x !== this); }
  set textContent(v) { this._t = v; if (v === "") this.children = []; }
  get textContent() { return this._t; }
}
const flush = () => new Promise((r) => setTimeout(r, 5));

async function page({ reject }) {
  const els = {};
  const document = {
    getElementById: (id) => (els[id] ||= new El()),
    createElement: () => new El(),
  };
  let socket;
  class WebSocket {
    constructor() { socket = this; this.sent = []; setTimeout(() => this.onopen(), 0); }
    send(text) {
      const f = JSON.parse(text); this.sent.push(f);
      const m = f.message || {};
      let answer = { answer: f.call, result: {} };
      if (m.type === "work/send" && m.message && m.message.result && reject) answer = { answer: f.call, error: "read-only device" };
      setTimeout(() => {
        this.onmessage({ data: JSON.stringify(answer) });
        const inner = m.message;
        if (m.type === "work/send" && inner && inner.id !== undefined && inner.method)
          this.emit({ id: inner.id, result: inner.method === "thread/list" ? { data: [{ id: "t1", preview: "one" }, { id: "t2", preview: "two" }] } : {} });
      }, 0);
    }
    emit(payload) { this.onmessage({ data: JSON.stringify({ event: { channel: "work://message", payload } }) }); }
    close() { this.onclose(); }
  }
  const fetch = async (u) => ({ ok: true, json: async () => ({ route: "lan" }) });
  const ctx = { document, WebSocket, fetch, location: { protocol: "http:", host: "h" }, JSON, Map, Promise, Error, setTimeout };
  vm.runInNewContext(source, ctx);
  await flush(); await flush(); await flush();
  return { els, get socket() { return socket; } };
}
const approval = (id, thread) => ({ id, method: "item/commandExecution/requestApproval", params: { threadId: thread, command: "cmd-" + id } });
const click = async (el) => { el.onclick(); await flush(); await flush(); };

// 1. A relay refusal keeps the card, enables the buttons again and says so.
{
  const p = await page({ reject: true });
  await click(p.els.sessions.children[0]);
  p.socket.emit(approval("a1", "t1"));
  const card = p.els.approvals.children[0];
  assert.ok(card, "card shown");
  await click(card.children[1]);
  assert.equal(p.els.approvals.children.length, 1, "card kept after refusal");
  assert.match(card.children[3].textContent, /Not sent: read-only device/);
  assert.equal(card.children[1].disabled, false);
}
// 2. A dropped connection keeps the card and shows it.
{
  const p = await page({ reject: false });
  await click(p.els.sessions.children[0]);
  p.socket.emit(approval("a2", "t1"));
  const card = p.els.approvals.children[0];
  p.socket.close();
  assert.match(p.els.route.textContent, /Disconnected/);
  await click(card.children[2]);
  assert.equal(p.els.approvals.children.length, 1);
  assert.match(card.children[3].textContent, /Not sent: disconnected/);
}
// 3. A confirmed answer removes the card.
{
  const p = await page({ reject: false });
  await click(p.els.sessions.children[0]);
  p.socket.emit(approval("a3", "t1"));
  await click(p.els.approvals.children[0].children[1]);
  assert.equal(p.els.approvals.children.length, 0);
}
// 4. Two threads with interleaved updates stay apart.
{
  const p = await page({ reject: false });
  await click(p.els.sessions.children[0]);
  p.socket.emit({ method: "item/agentMessage/delta", params: { threadId: "t1", delta: "A1 " } });
  p.socket.emit({ method: "item/agentMessage/delta", params: { threadId: "t2", delta: "B1 " } });
  p.socket.emit(approval("a4", "t2"));
  p.socket.emit({ method: "item/agentMessage/delta", params: { threadId: "t1", delta: "A2" } });
  p.socket.emit({ method: "item/agentMessage/delta", params: { delta: "unrouted" } });
  assert.equal(p.els.log.textContent, "A1 A2");
  assert.equal(p.els.approvals.children.length, 0, "t2 approval not under t1");
  await click(p.els.sessions.children[1]);
  assert.equal(p.els.title.textContent, "two");
  assert.equal(p.els.log.textContent, "B1 ");
  assert.equal(p.els.approvals.children.length, 1);
  assert.equal(p.els.approvals.children[0].children[0].textContent, "cmd-a4");
  await click(p.els.sessions.children[0]);
  assert.equal(p.els.log.textContent, "A1 A2");
  assert.equal(p.els.approvals.children.length, 0);
}
console.log("ok");
