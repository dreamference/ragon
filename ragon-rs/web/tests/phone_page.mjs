// Drives the real static/phone.js against a fake DOM and a scripted relay (no network).
// Usage: node phone_page.mjs <path to phone.js>; prints "ok" and exits 0 when every check holds.
import fs from "node:fs";
import vm from "node:vm";
import assert from "node:assert/strict";

const source = fs.readFileSync(process.argv[2], "utf8");
const html = fs.readFileSync(process.argv[2].replace(/phone\.js$/, "phone.html"), "utf8");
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

async function page({ reject, holdDecision, holdTurn, taskResponse, browser, hash, release = { notifications: true } }) {
  const els = { notify: Object.assign(new El(), { hidden: /<button id="notify" hidden>/.test(html) }) };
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
  const fetch = async (url) => url.endsWith("cloud-task") && taskResponse ? taskResponse : new Response(JSON.stringify({ route: "lan", ...release }));
  const ctx = { document, WebSocket, fetch, TextDecoder, location: { protocol: "http:", host: "h" }, JSON, Map, Promise, Error, setTimeout };
  // A browser with notifications: what was shown, the stored preference and the worker's messages.
  if (browser) {
    Object.assign(document, { hidden: false });
    ctx.Notification = { permission: browser.permission, requestPermission: async () => (ctx.Notification.permission = browser.answer) };
    ctx.localStorage = { getItem: (k) => browser.stored.get(k) ?? null, setItem: (k, v) => browser.stored.set(k, v), removeItem: (k) => browser.stored.delete(k) };
    const registration = { showNotification: async (title, options) => { browser.shown.push({ title, ...options }); } };
    ctx.navigator = { serviceWorker: {
      register: async (url, options) => { browser.registered = [url, options.scope]; return registration; },
      ready: Promise.resolve(registration),
      addEventListener: (_, handler) => { browser.message = handler; },
    } };
  }
  ctx.location.hash = hash || "";
  vm.runInNewContext(source, ctx);
  await flush(); await flush(); await flush();
  return { els, document, context: ctx, get socket() { return socket; } };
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
// Notifications from a background page, and the tap back to the exact thread.
const phone = (over) => ({ permission: "default", answer: "granted", stored: new Map(), shown: [], ...over });
const completed = (thread, status = "completed") => ({ method: "turn/completed", params: { threadId: thread, turn: { status } } });
const resumed = (p) => p.socket.sent.filter((f) => f.message.message?.method === "thread/resume").map((f) => f.message.message.params.threadId);
{
  const browser = phone();
  const p = await page({ browser });
  await click(p.els.sessions.children[0]);
  await click(p.els.sessions.children[1]);
  p.document.hidden = true;
  // Off until switched on: nothing is shown and nothing is asked.
  p.socket.emit(completed("t1"));
  assert.equal(browser.shown.length, 0);
  assert.equal(p.context.Notification.permission, "default");
  await click(p.els.notify);
  assert.deepEqual(browser.registered, ["/phone-sw.js", "/phone"]);
  // In front: no notification.
  p.document.hidden = false;
  p.socket.emit(completed("t1"));
  await flush();
  assert.equal(browser.shown.length, 0);
  p.document.hidden = true;
  p.socket.emit(completed("t1"));
  p.socket.emit(approval("n1", "t2"));
  p.socket.emit(approval("n1", "t2"));
  p.socket.emit(completed("t1", "interrupted"));
  p.socket.emit(completed("bad id"));
  await flush();
  assert.deepEqual(browser.shown.map((n) => [n.body, n.data.thread]), [["A turn finished.", "t1"], ["An approval is waiting.", "t2"]]);
  assert.ok(!JSON.stringify(browser.shown).includes("cmd-n1"), "no session content on the lock screen");
  // The tap opens the thread it names, not the one on screen.
  browser.message({ data: { type: "ragon-open", thread: "t1" } });
  await flush(); await flush();
  assert.equal(p.els.title.textContent, "one");
  assert.equal(resumed(p).at(-1), "t1");
  browser.message({ data: { type: "ragon-open", thread: "t2" } });
  await flush(); await flush();
  assert.equal(p.els.title.textContent, "two");
  assert.equal(resumed(p).at(-1), "t2");
  // Switched off again: silent.
  await click(p.els.notify);
  p.socket.emit(completed("t2"));
  assert.equal(browser.shown.length, 2);
  assert.equal(browser.stored.size, 0);
}
// The preference is kept across loads, and a permission the browser took back silences it.
{
  const browser = phone({ permission: "granted", stored: new Map([["ragon-phone-notify", "on"]]) });
  const p = await page({ browser });
  await click(p.els.sessions.children[0]);
  p.document.hidden = true;
  p.socket.emit(completed("t1"));
  await flush();
  assert.equal(browser.shown.length, 1);
  p.context.Notification.permission = "denied";
  p.socket.emit(completed("t1"));
  assert.equal(browser.shown.length, 1);
}
// A previous preference or tap cannot override a missing or disabled release switch.
for (const release of [{}, { notifications: false }, { notifications: "true" }]) {
  const browser = phone({ permission: "granted", stored: new Map([["ragon-phone-notify", "on"]]) });
  const p = await page({ browser, release, hash: "#thread=t2" });
  p.document.hidden = true;
  p.socket.emit(completed("t1"));
  p.socket.emit(approval("off", "t2"));
  await flush();
  assert.equal(p.els.notify.hidden, true, "release switch off hides the notification control");
  assert.equal(browser.registered, undefined, "release switch off does not register a worker");
  assert.equal(browser.shown.length, 0);
  assert.deepEqual(resumed(p), [], "release switch off ignores a stale tap");
  await click(p.els.sessions.children[0]);
  assert.deepEqual(resumed(p), ["t1"], "manual attach works with notifications off");
}
// A running page and its installed worker cannot use the old switch value.
{
  const release = { notifications: true };
  const browser = phone({ permission: "granted", stored: new Map([["ragon-phone-notify", "on"]]) });
  const p = await page({ browser, release });
  assert.ok(browser.registered);
  release.notifications = false;
  p.document.hidden = true;
  p.socket.emit(completed("t1"));
  p.socket.emit(approval("disabled", "t2"));
  browser.message({ data: { type: "ragon-open", thread: "t2" } });
  await flush(); await flush();
  assert.equal(browser.shown.length, 0, "running page checks the release switch before showing");
  assert.deepEqual(resumed(p), [], "running page checks the release switch before reopening");
}
// A refused permission says so and stores nothing.
{
  const browser = phone({ answer: "denied" });
  const p = await page({ browser });
  await click(p.els.notify);
  assert.match(p.els.notifyout.textContent, /blocked/);
  assert.equal(browser.stored.size, 0);
}
// A revoked device: the socket is closed, so a later tap attaches nothing.
{
  const browser = phone({ permission: "granted" });
  const p = await page({ browser });
  p.socket.close();
  const before = resumed(p).length;
  browser.message({ data: { type: "ragon-open", thread: "t1" } });
  await flush();
  assert.equal(resumed(p).length, before);
  assert.match(p.els.route.textContent, /Disconnected/);
}
// The page a tap opened anew attaches to the thread in its address.
{
  const p = await page({ hash: "#thread=t2" });
  await flush(); await flush();
  assert.deepEqual(resumed(p), ["t2"]);
}
// The worker: a tap goes to the open phone page, else opens one; a bad id does neither.
{
  const worker = fs.readFileSync(process.argv[2].replace(/phone\.js$/, "phone-sw.js"), "utf8");
  const tap = async (windows, thread) => {
    const done = [];
    let handler, waited;
    vm.runInNewContext(worker, { URL, self: { addEventListener: (_, h) => { handler = h; }, clients: {
      matchAll: async () => windows.map((url) => ({ url, postMessage: (m) => done.push(["post", url, m.thread]), focus: async () => done.push(["focus", url]) })),
      openWindow: async (url) => done.push(["open", url]),
    } } });
    handler({ notification: { data: { thread }, close() {} }, waitUntil: (p) => { waited = p; } });
    await waited;
    return done;
  };
  assert.deepEqual(await tap(["https://h/", "https://h/phone"], "t2"), [["post", "https://h/phone", "t2"], ["focus", "https://h/phone"]]);
  assert.deepEqual(await tap(["https://h/"], "t2"), [["open", "/phone#thread=t2"]]);
  assert.deepEqual(await tap(["https://h/phone"], "../x y"), []);
}
console.log("ok");
