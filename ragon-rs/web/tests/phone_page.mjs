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
// The scripted relay's answers still on their way. `flush` waits for them, not for a time: a timer
// of Windows ticks every 15 ms, so a fixed 5 ms could end before an answer of 0 ms.
let pending = 0;
const later = (fn) => { pending += 1; setTimeout(() => { pending -= 1; fn(); }, 0); };
const flush = async () => {
  for (let quiet = 0; quiet < 2; quiet = pending ? 0 : quiet + 1) await new Promise((r) => setTimeout(r, 2));
};

async function page({ reject, holdDecision, holdTurn, taskResponse }) {
  const els = {};
  const document = {
    getElementById: (id) => (els[id] ||= new El()),
    createElement: () => new El(),
  };
  let socket;
  class WebSocket {
    constructor() { socket = this; this.sent = []; later(() => this.onopen()); }
    send(text) {
      const f = JSON.parse(text); this.sent.push(f);
      const m = f.message || {};
      let answer = { answer: f.call, result: {} };
      if (m.type === "work/send" && m.message && m.message.result && reject) answer = { answer: f.call, error: "read-only device" };
      if (holdDecision && m.message?.result) {
        this.releaseDecision = () => this.onmessage({ data: JSON.stringify(answer) });
        return;
      }
      later(() => {
        this.onmessage({ data: JSON.stringify(answer) });
        const inner = m.message;
        if (holdTurn && inner?.method === "turn/start") {
          this.turnAcknowledged = true;
          return;
        }
        if (m.type === "work/send" && inner && inner.id !== undefined && inner.method)
          this.emit({ id: inner.id, result: inner.method === "thread/list" ? { data: [{ id: "t1", preview: "one" }, { id: "t2", preview: "two" }] } : {} });
      });
    }
    emit(payload) { this.onmessage({ data: JSON.stringify({ event: { channel: "work://message", payload } }) }); }
    close() { this.onclose(); }
  }
  const fetch = async (url) => url.endsWith("cloud-task") && taskResponse ? taskResponse : new Response(JSON.stringify({ route: "lan" }));
  const ctx = { document, WebSocket, fetch, TextDecoder, location: { protocol: "http:", host: "h" }, JSON, Map, Promise, Error, setTimeout };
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
  assert.match(p.els.approvals.children[0].children[3].textContent, /Not sent: read-only device/);
  assert.equal(p.els.approvals.children[0].children[1].disabled, false);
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
  assert.match(p.els.approvals.children[0].children[3].textContent, /Not sent: disconnected/);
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
  // A delta for a thread that is not on screen is kept, never shown.
  assert.equal(p.els.log.textContent, "A1 ");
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
// The server acknowledged work/send but never returned the inner RPC.
{
  const p = await page({ holdTurn: true });
  await click(p.els.sessions.children[0]);
  p.els.say = new El(); p.els.say.value = "hello";
  const sent = p.els.send.onclick();
  await flush();
  assert.ok(p.socket.turnAcknowledged);
  p.socket.close();
  assert.equal(await Promise.race([sent.then(() => "settled"), flush().then(() => "stuck")]), "settled");
  assert.match(p.els.route.textContent, /disconnected/i);
  assert.equal(p.els.say.value, "hello");
}

// Request IDs are scoped to a connection. A stale card cannot answer on a new socket.
{
  const p = await page({});
  await click(p.els.sessions.children[0]);
  p.socket.emit(approval("stale", "t1"));
  const old = p.socket, card = p.els.approvals.children[0];
  old.close();
  await click(p.els.refresh);
  await click(card.children[1]);
  assert.equal(p.socket.sent.filter(f => f.message.message?.result).length, 0);
  assert.equal(p.socket, old);
}

// A replacement card represents the same in-flight decision.
{
  const p = await page({ holdDecision: true });
  await click(p.els.sessions.children[0]);
  p.socket.emit(approval("a5", "t1"));
  p.els.approvals.children[0].children[1].onclick();
  await click(p.els.sessions.children[1]);
  await click(p.els.sessions.children[0]);
  const replacement = p.els.approvals.children[0];
  assert.ok(replacement.children[1].disabled && replacement.children[2].disabled);
  replacement.children[2].onclick();
  assert.equal(p.socket.sent.filter(f => f.message.message?.result).length, 1);
  p.socket.releaseDecision();
  await flush();
  assert.equal(p.els.approvals.children.length, 0);
}
// A decision resolved by another client cannot be answered through a stale card.
{
  const p = await page({});
  await click(p.els.sessions.children[0]);
  p.socket.emit(approval("other", "t1"));
  const stale = p.els.approvals.children[0];
  p.socket.emit({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: "other" } });
  assert.equal(p.els.approvals.children.length, 0);
  await click(stale.children[1]);
  assert.equal(p.socket.sent.filter(f => f.message.message?.result).length, 0);
}

// A log over the limit keeps its end; the connection stays and the turn goes on.
{
  const p = await page({});
  const say = (delta) => p.socket.emit({ method: "item/agentMessage/delta", params: { threadId: "t1", delta } });
  await click(p.els.sessions.children[0]);
  say("start" + "x".repeat(65531));
  assert.equal(p.els.log.textContent.length, 65536);
  say(" the end");
  assert.equal(p.els.log.textContent.length, 65536);
  assert.ok(p.els.log.textContent.endsWith("x the end") && !p.els.log.textContent.includes("start"));
  assert.doesNotMatch(p.els.route.textContent, /limit|disconnected/i);
  say(" and more");
  assert.ok(p.els.log.textContent.endsWith(" the end and more"));
  // The cut never leaves the second half of a character at the start.
  say("\u{1F600}" + "y".repeat(65535));
  assert.equal(p.els.log.textContent, "y".repeat(65535));
}

// A question this page has no form for is shown as waiting elsewhere, until it is answered there.
for (const method of ["item/permissions/requestApproval", "item/tool/requestUserInput", "mcpServer/elicitation/request"]) {
  const p = await page({});
  await click(p.els.sessions.children[0]);
  // A large form is no reason to drop the connection.
  p.socket.emit({ id: 7, method, params: { threadId: "t1", form: "f".repeat(9000) } });
  const cards = p.els.approvals.children;
  assert.equal(cards.length, 1, method);
  assert.match(cards[0].children[0].textContent, /waits for an answer/);
  assert.equal(cards[0].children.length, 1, "no Approve or Decline on it");
  p.socket.emit({ id: 8, method, params: { threadId: "t2" } });
  assert.match(p.els.route.textContent, /question is waiting in another session/);
  p.socket.emit({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: 7 } });
  assert.equal(p.els.approvals.children.length, 0);
}
// A request no person answers shows nothing.
{
  const p = await page({});
  await click(p.els.sessions.children[0]);
  p.socket.emit({ id: 9, method: "item/tool/call", params: { threadId: "t1" } });
  assert.equal(p.els.approvals.children.length, 0);
}

// An upload reply can arrive in chunks with no declared length.
{
  const p = await page({ taskResponse: new Response(new ReadableStream({
    start(c) { c.enqueue(new Uint8Array(1 << 20)); c.enqueue(new Uint8Array(1)); c.close(); }
  })) });
  await p.els.task.onclick();
  assert.match(p.els.taskout.textContent, /too large/i);
}
console.log("ok");
