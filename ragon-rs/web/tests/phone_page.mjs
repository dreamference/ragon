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

async function page({ reject, refuseMethod, holdDecision, holdTurn, taskResponse, browser, hash, csrf, release = { notifications: true } }) {
  const els = Object.fromEntries(["notify", "back"].map((id) => [id, Object.assign(new El(), { hidden: html.includes(`<button id="${id}" hidden>`) })]));
  const document = {
    getElementById: (id) => (els[id] ||= new El()),
    createElement: () => new El(),
  };
  let socket;
  class WebSocket {
    constructor(...asked) { this.asked = asked; socket = this; this.sent = []; later(() => this.onopen()); }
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
        if (inner?.method && inner.method === refuseMethod) {
          this.emit({ id: inner.id, error: { message: "refused " + refuseMethod } });
          return;
        }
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
  // The node: `linked` names the hosts it would open now, `push` keeps what the page asked of it.
  const node = { linked: new Set(), push: [], refuse: false, ...browser?.node };
  const sent = [];
  const fetch = async (url, options = {}) => {
    if (options.method) sent.push([options.method, url, options.headers?.["x-ragon-csrf"]]);
    if (url === "/auth/csrf") return csrf ? new Response(JSON.stringify({ csrf })) : new Response("not found", { status: 404 });
    if (url.endsWith("cloud-task") && taskResponse) return taskResponse;
    if (node.refuse) return new Response("{}", { status: 401 });
    if (url.startsWith("/api/phone/push")) {
      if (options.method) { node.push.push([options.method, options.body && JSON.parse(options.body)]); return new Response("{}"); }
      const on = new URL(url, "http://h").searchParams.get("host");
      return new Response(JSON.stringify({ allowed: on === null || node.linked.has(on), key: "AQID" }));
    }
    return new Response(JSON.stringify({ route: "lan", ...release }));
  };
  const location = { protocol: "http:", host: "h", reloads: 0, reload() { this.reloads += 1; } };
  const ctx = { document, WebSocket, fetch, TextDecoder, location, JSON, Map, Promise, Error, setTimeout, atob };
  // A browser with notifications: what was shown, the stored preference and the worker's messages.
  if (browser) {
    Object.assign(document, { hidden: false });
    ctx.Notification = { permission: browser.permission, requestPermission: async () => (ctx.Notification.permission = browser.answer) };
    ctx.localStorage = { getItem: (k) => browser.stored.get(k) ?? null, setItem: (k, v) => browser.stored.set(k, v), removeItem: (k) => browser.stored.delete(k) };
    const registration = { pushManager: browser.pushManager, showNotification: async (title, options) => { browser.shown.push({ title, ...options }); } };
    ctx.navigator = { serviceWorker: {
      register: async (url, options) => { browser.registered = [url, options.scope]; return registration; },
      ready: Promise.resolve(registration),
      addEventListener: (_, handler) => { browser.message = handler; },
    } };
  }
  ctx.location.hash = hash || "";
  vm.runInNewContext(source, ctx);
  await flush(); await flush(); await flush();
  return { els, document, node, sent, context: ctx, browserMessage: (data, ports) => browser.message({ data, ports }), get socket() { return socket; } };
}
const approval = (id, thread) => ({ id, method: "item/commandExecution/requestApproval", params: { threadId: thread, command: "cmd-" + id } });
const click = async (el) => { el.onclick(); await flush(); await flush(); };

// #7145 P04. Both refusals go through real page handlers and an app-server error frame.
{
  const p = await page({ refuseMethod: "initialize" });
  assert.match(p.els.route.textContent, /refused initialize/);
  assert.equal(p.document.getElementById("sessions").children.length, 0);
  assert.ok(!p.socket.sent.some((frame) => frame.message.message?.method === "thread/list"));
}
{
  const p = await page({ refuseMethod: "turn/start" });
  await click(p.els.sessions.children[0]);
  p.document.getElementById("say").value = "unfinished draft";
  await click(p.els.send);
  assert.match(p.els.route.textContent, /refused turn\/start/);
  assert.equal(p.els.say.value, "unfinished draft");
}

// #7145 P01. Strict expected failure for the missing error on a completed, failed turn.
{
  const p = await page({});
  await click(p.els.sessions.children[0]);
  p.socket.emit({ method: "turn/completed", params: {
    threadId: "t1",
    turn: { id: "failed-turn", status: "failed", error: { message: "fixture model refused the turn" } },
  } });
  assert.throws(() => assert.match(p.els.log.textContent, /fixture model refused the turn/),
    { code: "ERR_ASSERTION" }, "bug #7145 P01: a failed turn's reason should appear in the conversation");
}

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

// On the public front the CSRF value goes with the socket, as its subprotocol, and with every change;
// a route without one (this node's own address, a front with no sign-in of its own) sends none.
{
  const release = { notifications: true, route: "internet", risk: "The internet route." };
  const mine = { options: { applicationServerKey: Uint8Array.from([1, 2, 3]).buffer }, unsubscribe: async () => true, toJSON: () => ({ endpoint: "https://push/1" }) };
  for (const [csrf, on, asked] of [["c5rf", release, ["ws://h/ws", ["ragon-csrf.c5rf"]]], [undefined, release, ["ws://h/ws"]], ["c5rf", undefined, ["ws://h/ws"]]]) {
    const browser = { permission: "granted", stored: new Map(), shown: [], pushManager: { getSubscription: async () => mine } };
    const p = await page({ csrf, release: on, browser });
    assert.deepEqual(JSON.parse(JSON.stringify(p.socket.asked)), asked);
    assert.equal(p.els.sessions.children.length, 2, "the sessions are listed");
    await click(p.els.notify);
    await click(p.els.notify);
    await p.els.task.onclick();
    const value = asked.length > 1 ? csrf : undefined;
    assert.deepEqual(p.sent, [["POST", "/api/phone/push", value], ["DELETE", "/api/phone/push", value], ["POST", "/api/phone/cloud-task", value]]);
  }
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
const completed = (thread, status = "completed", id) => ({ method: "turn/completed", params: { threadId: thread, turn: { status, id } } });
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
const on = (over) => phone({ permission: "granted", stored: new Map([["ragon-phone-notify", "on"]]), ...over });
// The socket of a page in the background is gone: a tap loads the page again at the thread it names.
{
  const p = await page({ browser: on() });
  p.socket.close();
  const before = resumed(p).length;
  p.browserMessage({ type: "ragon-open", host: null, thread: "t1" });
  await flush(); await flush();
  assert.equal(p.context.location.hash, "#thread=t1");
  assert.equal(p.context.location.reloads, 1);
  assert.equal(resumed(p).length, before, "nothing is sent on the closed socket");
}
// A revoked device, or one that switched the notifications off: a tap opens nothing.
for (const [name, change] of [["revoked", (p) => { p.node.refuse = true; }], ["opted out", (p) => p.context.localStorage.removeItem("ragon-phone-notify")]]) {
  const p = await page({ browser: on() });
  change(p);
  p.socket.close();
  p.browserMessage({ type: "ragon-open", host: null, thread: "t1" });
  await flush(); await flush();
  assert.equal(p.context.location.reloads, 0, name);
  assert.deepEqual(resumed(p), [], name);
}
// The page a tap opened anew attaches to the thread in its address, on this node.
{
  const p = await page({ browser: on(), hash: "#thread=t2" });
  await flush(); await flush();
  assert.deepEqual(resumed(p), ["t2"]);
  assert.deepEqual(p.socket.sent[0].message, { type: "work/start", bounded: true });
}
{
  const p = await page({ browser: phone({ permission: "granted" }), hash: "#thread=t2" });
  await flush(); await flush();
  assert.deepEqual(resumed(p), [], "never switched on in this browser");
}
// A tap for a linked computer opens that computer and that thread.
{
  const p = await page({ browser: on({ node: { linked: new Set(["h1"]) } }), hash: "#host=h1&thread=t2" });
  await flush(); await flush();
  assert.deepEqual(p.socket.sent[0].message, { type: "work/start", host: "h1" });
  assert.deepEqual(resumed(p), ["t2"]);
  assert.equal(p.els.back.hidden, false);
  // The host unlinked: its connection ends and the page says so.
  p.socket.onmessage({ data: JSON.stringify({ event: { channel: "work://exit", payload: null } }) });
  assert.match(p.els.route.textContent, /not connected any more/);
  await click(p.els.back);
  assert.deepEqual([p.context.location.hash, p.context.location.reloads], ["", 1]);
  // Loaded again at the address Back left, in the same browser: this node's list, no thread open, no Back.
  const list = await page({ browser: on({ node: { linked: new Set(["h1"]) } }), hash: p.context.location.hash });
  assert.deepEqual(list.socket.sent[0].message, { type: "work/start", bounded: true });
  assert.deepEqual(list.els.sessions.children.map((row) => row.textContent), ["one", "two"]);
  assert.deepEqual(resumed(list), []);
  assert.equal(list.els.back.hidden, true);
  await click(list.els.sessions.children[1]);
  assert.deepEqual(resumed(list), ["t2"]);
}
// A linked computer that is not this account's now, or is no longer: its thread opens nowhere, and
// never on this node under the same id.
{
  const p = await page({ browser: on(), hash: "#host=h2&thread=t2" });
  await flush(); await flush();
  assert.deepEqual(p.socket.sent[0].message, { type: "work/start", bounded: true });
  assert.deepEqual(resumed(p), []);
}
// An open page and a tap for another computer: it loads again there, and only if the node allows it.
{
  const p = await page({ browser: on({ node: { linked: new Set(["h1"]) } }) });
  p.browserMessage({ type: "ragon-open", host: "h2", thread: "t1" });
  await flush(); await flush();
  assert.equal(p.context.location.reloads, 0);
  p.browserMessage({ type: "ragon-open", host: "h1", thread: "t1" });
  await flush(); await flush();
  assert.deepEqual([p.context.location.hash, p.context.location.reloads], ["#host=h1&thread=t1", 1]);
  assert.deepEqual(resumed(p), [], "never on this node");
}
// With push: the subscription goes to the node, the page raises none of its own, and off is off.
{
  let mine = null, asked;
  const pushManager = {
    getSubscription: async () => mine,
    subscribe: async (options) => {
      asked = options;
      return (mine = { options, unsubscribe: async () => { mine = null; return true; }, toJSON: () => ({ endpoint: "https://push/1" }) });
    },
  };
  const browser = phone({ pushManager });
  const p = await page({ browser });
  assert.equal(mine, null, "nothing before the button");
  assert.deepEqual(p.node.push, []);
  await click(p.els.notify);
  assert.deepEqual([asked.userVisibleOnly, [...asked.applicationServerKey]], [true, [1, 2, 3]]);
  assert.deepEqual(p.node.push, [["POST", { endpoint: "https://push/1" }]]);
  p.document.hidden = true;
  p.socket.emit(completed("t1"));
  await flush();
  assert.equal(browser.shown.length, 0, "the node pushes it");
  await click(p.els.notify);
  assert.deepEqual(p.node.push.at(-1), ["DELETE", undefined]);
  assert.equal(mine, null);
  assert.equal(browser.stored.size, 0);
  // A subscription made for another node's key is replaced.
  browser.permission = "granted";
  browser.stored.set("ragon-phone-notify", "on");
  let ended = false;
  mine = { options: { applicationServerKey: Uint8Array.from([9]).buffer }, unsubscribe: async () => { ended = true; mine = null; return true; } };
  await page({ browser });
  assert.ok(ended && mine);
}
// The worker: a tap goes to the open phone page, else opens one; a bad id does neither.
{
  const worker = fs.readFileSync(process.argv[2].replace(/phone\.js$/, "phone-sw.js"), "utf8");
  // `node` answers the worker's question: a status and a body, or null when it cannot be reached.
  const run = async (kind, event, windows = [], node = [200, { allowed: true }]) => {
    const done = [], handlers = {};
    let waited;
    // The worker's bounded wait is cut short here: a page that answers does so at once.
    vm.runInNewContext(worker, { URL, encodeURIComponent, MessageChannel, clearTimeout, setTimeout: (f) => setTimeout(f, 50),
      fetch: async (url) => {
        done.push(["ask", url]);
        if (!node) throw new Error("offline");
        return new Response(JSON.stringify(node[1]), { status: node[0] });
      },
      self: { addEventListener: (name, h) => { handlers[name] = h; }, registration: { showNotification: async (title, o) => done.push(["show", title, o]) }, clients: {
        matchAll: async () => windows.map(([url, visibilityState, live]) => ({ url, visibilityState, postMessage: (m, ports) => (typeof live === "function" ? live(m, ports) : live ? live.browserMessage(m, ports) : done.push(["post", url, m.host, m.thread])), focus: async () => done.push(["focus", url]) })),
        openWindow: async (url) => done.push(["open", url]),
      } } });
    handlers[kind]({ ...event, waitUntil: (p) => { waited = p; } });
    await waited;
    return done;
  };
  const tap = (windows, thread, host) => run("notificationclick", { notification: { data: { thread, host }, close() {} } }, windows.map((url) => [url, "hidden"]));
  assert.deepEqual(await tap(["https://h/", "https://h/phone"], "t2"), [["post", "https://h/phone", null, "t2"], ["focus", "https://h/phone"]]);
  assert.deepEqual(await tap(["https://h/phone"], "t2", "h1"), [["post", "https://h/phone", "h1", "t2"], ["focus", "https://h/phone"]]);
  assert.deepEqual(await tap(["https://h/"], "t2"), [["open", "/phone#thread=t2"]]);
  assert.deepEqual(await tap([], "t2", "h1"), [["open", "/phone#host=h1&thread=t2"]]);
  assert.deepEqual(await tap(["https://h/phone"], "../x y"), []);
  assert.deepEqual(await tap(["https://h/phone"], "t2", "h1&x"), []);
  // A push with no page open: shown with ids and a fixed text, and only while the node allows it.
  const push = (message, windows, node) => run("push", { data: { json: () => message } }, windows, node);
  const event = { v: 1, host: "h1", thread: "t2", kind: "approval" };
  const shown = (done) => done.filter(([what]) => what === "show").map(([, title, o]) => [title, o.body, o.data]);
  const notice = [["Ragon", "An approval is waiting.", { host: "h1", thread: "t2" }]];
  assert.deepEqual(JSON.parse(JSON.stringify(shown(await push(event)))), notice);
  // #7146 P15. The node currently gives a waiting question the same kind as an approval.
  const [question] = shown(await push({ ...event, thread: "question" }));
  assert.deepEqual(JSON.parse(JSON.stringify(question[2])), { host: "h1", thread: "question" });
  assert.throws(() => assert.doesNotMatch(question[1], /approval/i), { code: "ERR_ASSERTION" },
    "bug #7146 P15: the lock-screen text should also describe a waiting question");

  assert.deepEqual((await push(event))[0], ["ask", "/api/phone/push?host=h1"]);
  assert.equal(shown(await push({ ...event, host: null, kind: "turn" }))[0][1], "A turn finished.");
  assert.equal(shown(await push(event, [["https://h/phone", "hidden"]])).length, 1);
  async function visible_page_on_other_host_preserves_push() {
    const browser = on({ node: { linked: new Set(["h2"]) } });
    const other = await page({ browser, hash: "#host=h2&thread=t2" });
    await flush(); await flush();
    assert.ok(other.socket.sent.some((frame) => frame.message?.type === "work/start" && frame.message.host === "h2"));
    const windows = [["https://h/phone#host=h2&thread=t2", "visible", other]];
    // The same thread and kind, heard from the other computer.
    other.socket.emit(approval("o1", "t2"));
    assert.equal(shown(await push(event, windows)).length, 1, "an unrelated phone page cannot handle this push");
  }
  await visible_page_on_other_host_preserves_push();
  // A visible page that has the event itself answers for it, and no notification is shown.
  const watching = async (hash = "#host=h1&thread=t2") => {
    const p = await page({ browser: on({ node: { linked: new Set(["h1"]) } }), hash });
    await flush(); await flush();
    return [p, [["https://h/phone" + hash, "visible", p]]];
  };
  const turn = { ...event, kind: "turn", turn: "u1" };
  async function a_page_that_has_the_event_suppresses_the_push() {
    const [p, windows] = await watching();
    p.socket.emit(approval("w1", "t2"));
    assert.equal(shown(await push(turn, windows)).length, 1, "an approval card is not a finished turn");
    p.socket.emit(completed("t2", "completed", "u1"));
    assert.equal(shown(await push(turn, windows)).length, 0, "the page saw the turn end");
    assert.equal(shown(await push(turn, windows)).length, 1, "one end of a turn answers one push");
    assert.equal(shown(await push({ ...event, thread: "t1" }, windows)).length, 1, "another thread");
    assert.equal(shown(await push({ ...event, host: null }, windows)).length, 1, "another computer");
  }
  await a_page_that_has_the_event_suppresses_the_push();
  async function an_old_turn_does_not_answer_a_later_push() {
    const [p, windows] = await watching();
    p.socket.emit(completed("t2", "completed", "u1"));
    p.context.Date = { now: () => Date.now() + 120000 };
    assert.equal(shown(await push(turn, windows)).length, 1);
  }
  await an_old_turn_does_not_answer_a_later_push();
  async function a_page_with_a_closed_socket_does_not_suppress() {
    const [p, windows] = await watching();
    p.socket.emit(completed("t2", "completed", "u1"));
    p.socket.close();
    assert.equal(shown(await push(turn, windows)).length, 1);
  }
  await a_page_with_a_closed_socket_does_not_suppress();
  async function a_page_that_does_not_answer_does_not_suppress() {
    assert.equal(shown(await push(turn, [["https://h/phone", "visible"]])).length, 1);
  }
  await a_page_that_does_not_answer_does_not_suppress();
  // The page knows approval A; the push is about B, which has not reached it. A push names no approval.
  async function another_approval_of_the_thread_does_not_suppress() {
    const [p, windows] = await watching();
    p.socket.emit(approval("A", "t2"));
    assert.equal(shown(await push(event, windows)).length, 1);
  }
  await another_approval_of_the_thread_does_not_suppress();
  async function another_turn_within_the_minute_does_not_suppress() {
    const [p, windows] = await watching();
    p.socket.emit(completed("t2", "completed", "u1"));
    assert.equal(shown(await push({ ...turn, turn: "u2" }, windows)).length, 1, "the page has not heard the second turn end");
    assert.equal(shown(await push({ ...turn, turn: undefined }, windows)).length, 1, "a push that names no turn");
    // The pushes come in the other order, and the second message had its items cut off.
    p.socket.emit({ method: "turn/completed", params: { threadId: "t2", truncated: 9, turnId: "u2" } });
    assert.equal(shown(await push({ ...turn, turn: "u2" }, windows)).length, 0, "the second turn");
    assert.equal(shown(await push(turn, windows)).length, 0, "the first turn, pushed late");
  }
  await another_turn_within_the_minute_does_not_suppress();
  async function a_send_that_throws_does_not_suppress() {
    const [p, windows] = await watching();
    const gone = ["https://h/phone", "visible", () => { throw new Error("the client is gone"); }];
    assert.equal(shown(await push(turn, [gone])).length, 1);
    p.socket.emit(completed("t2", "completed", "u1"));
    assert.equal(shown(await push(turn, [gone, ...windows])).length, 0, "the other page still answers");
  }
  await a_send_that_throws_does_not_suppress();
  for (const node of [[401, {}], [403, {}], [404, {}], [200, { allowed: false }], [200, {}]]) {
    assert.equal(shown(await push(event, [], node)).length, 0, "refused: " + JSON.stringify(node));
  }
  assert.equal(shown(await push(event, [], null)).length, 1, "a phone off the LAN still learns that something waits");
  for (const bad of [{ ...event, thread: "../x" }, { ...event, host: "a&b" }, { ...event, kind: "text" }, { ...event, v: 2 }, null]) {
    assert.deepEqual(await push(bad), []);
  }
}
// An approval shows all it asks for: each case of the list the app's cards are held to as well.
const text = (node) => [node.textContent, ...node.children.map(text)].filter(Boolean).join("\n");

async function oversized_approval_keeps_other_cards_usable() {
  const p = await page({});
  await click(p.els.sessions.children[0]);
  const first = approval("long", "t1");
  first.params.command = "echo " + "x".repeat(8192);
  first.params.turnId = "turn";
  first.params.itemId = "item";
  p.socket.emit(first);
  assert.match(text(p.els.approvals), /too large to display/, "large approval needs an answer elsewhere");
  assert.doesNotMatch(text(p.els.approvals), /Approve|Decline/);
  assert.doesNotMatch(p.els.route.textContent, /limit reached/i);
  const next = approval("next", "t1");
  p.socket.emit(next);
  await click(p.els.approvals.children[1].children[1]);
  assert.deepEqual(p.socket.sent.at(-1).message.message.result, { decision: "accept" });
  assert.equal(p.socket.sent.at(-1).message.message.id, "next");
  p.socket.emit({ method: "serverRequest/resolved", params: { requestId: "long" } });
  assert.equal(p.els.approvals.children.length, 0);
  p.socket.emit(first);
  p.socket.emit({ ...next, params: { ...next.params, turnId: "turn", itemId: "item" } });
  assert.equal(p.els.approvals.children.length, 1, "the newer approval supersedes the notice");
  assert.match(text(p.els.approvals), /cmd-next/);
}
await oversized_approval_keeps_other_cards_usable();

// A session whose whole history is more than one message may be: the page asks for a part of it.
// The stand-in answers as the app-server and the relay do, with the approval that waits right after.
async function opens_long_session_with_bounded_resume() {
  const p = await page({});
  const send = p.socket.send, asked = [];
  p.socket.send = function (raw) {
    const frame = JSON.parse(raw), inner = frame.message?.message;
    if (!["thread/resume", "thread/turns/list"].includes(inner?.method)) return send.call(this, raw);
    this.sent.push(frame); asked.push([inner.params, frame.message.bounded]);
    this.onmessage({ data: JSON.stringify({ answer: frame.call, result: {} }) });
    const answer = (result) => { if (this.onmessage) this.emit({ id: inner.id, result }); };
    if (inner.method === "thread/turns/list") {
      if (p.refuse) return this.emit({ id: inner.id, error: { message: "not now" } });
      return answer(inner.params.cursor === "c1" ? { data: [{ id: "u0", items: [{ type: "userMessage", id: "m0", text: "first question" }] }], nextCursor: null }
        : { data: [{ id: "u3", items: [{ type: "userMessage", id: "m3", text: "fourth question" }, { type: "agentMessage", id: "a3", text: "LIVE" }] },
          { id: "u2", items: [{ type: "userMessage", id: "m2", text: "third question" }, { type: "agentMessage", id: "a2", text: "begun before" }] },
          { id: "u1", items: [{ type: "userMessage", id: "m1", text: "second question" }, { type: "agentMessage", id: "a1", text: "long answer", cut: true }] }], nextCursor: "c1" });
    }
    const change = { type: "fileChange", id: "f", status: "inProgress", changes: [{ path: "a.ts", kind: { type: "add" }, diff: "" }] };
    const bounded = inner.params.excludeTurns === true && inner.params.initialTurnsPage?.limit === 1 && inner.params.initialTurnsPage.itemsView === "full" && frame.message.bounded === true;
    const old = { id: "u0", items: [{ type: "commandExecution", id: "c", status: "completed", command: "make", aggregatedOutput: "x".repeat(1 << 20) }] };
    answer({ thread: { id: "t1", turns: [...(bounded ? [] : [old]), { id: "u2", items: [change] }] } });
    if (bounded) this.emit({ id: "s1", method: "item/fileChange/requestApproval", params: { threadId: "t1", turnId: "u2", itemId: "f" } });
  };
  await Promise.allSettled([p.els.sessions.children[0].onclick()]);
  await flush();
  assert.doesNotMatch(p.els.route.textContent, /limit reached/i, "a long session opens");
  assert.equal(p.els.title.textContent, "one");
  // The approval that waits is shown whole and can be given.
  assert.match(text(p.els.approvals), /Create a\.ts[^]*Approve/);
  await click(p.els.approvals.children[0].children.find((child) => child.textContent === "Approve"));
  const { result, seen } = p.socket.sent.at(-1).message.message;
  assert.deepEqual([result, seen.item], [{ decision: "accept" }, { changes: [{ path: "a.ts", kind: { type: "add" } }] }]);
  // The page says what it leaves out, and loads it when asked.
  assert.equal(p.els.past.hidden, false);
  assert.equal(p.els.pastnote.textContent, "Older messages are not shown.");
  assert.equal(p.els.older.textContent, "");
  p.socket.emit({ method: "item/agentMessage/delta", params: { threadId: "t1", turnId: "u2", itemId: "a2", delta: "before" } });
  p.socket.emit({ method: "turn/started", params: { threadId: "t1", turn: { id: "u3", items: [], status: "inProgress" } } });
  p.socket.emit({ method: "item/agentMessage/delta", params: { threadId: "t1", turnId: "u3", itemId: "a3", delta: "LIVE" } });
  p.refuse = true;
  await click(p.els.loadolder);
  assert.equal(p.els.pastnote.textContent, "Older messages are not shown. They could not be loaded: not now");
  assert.equal(p.els.loadolder.hidden || p.els.loadolder.disabled, false, "it can be tried again");
  p.refuse = false;
  await click(p.els.loadolder);
  // A turn the page heard from its start is in its log and is not shown twice; one it joined later is shown whole.
  assert.equal(p.els.older.textContent, "You: second question\n\nRagon: long answer … (cut)\n\nYou: third question\n\nRagon: begun before\n\nYou: fourth question\n\n");
  assert.equal(p.els.pastnote.textContent, "Older messages are not shown.");
  await click(p.els.loadolder);
  assert.match(p.els.older.textContent, /^You: first question\n\nYou: second question/);
  assert.deepEqual([p.els.pastnote.textContent, p.els.loadolder.hidden], ["", true], "nothing is left out");
  assert.ok(asked.every(([params, bounded]) => params.threadId === "t1" && bounded === true));
  // Another session has nothing of this one's.
  await click(p.els.sessions.children[1]);
  assert.equal(p.els.older.textContent, "");
}
await opens_long_session_with_bounded_resume();

// A live event larger than one message may be comes cut, once the page asks for it. An approval that was
// cut says so in its `truncated`: the page shows that it waits, and gives no answer to it.
async function takes_large_events_cut() {
  const p = await page({});
  const cut = { id: "huge", method: "item/commandExecution/requestApproval", params: { threadId: "t1", turnId: "turn", itemId: "item", truncated: 2097152 } };
  await click(p.els.sessions.children[0]);
  p.socket.emit(cut);
  assert.match(text(p.els.approvals), /too large to display/, "a cut approval needs an answer elsewhere");
  assert.doesNotMatch(text(p.els.approvals), /Approve|Decline/);
  p.socket.emit({ method: "serverRequest/resolved", params: { requestId: "huge" } });
  assert.equal(p.els.approvals.children.length, 0);
}
await takes_large_events_cut();

const vectors = JSON.parse(fs.readFileSync(new URL("../vectors/approval-scope.json", import.meta.url), "utf8"));
for (const { name, method, params, ran, changes, approve, shown } of vectors.cases) {
  const p = await page({});
  assert.deepEqual(p.socket.sent.find((f) => f.message.message?.method === "initialize").message.message.params.capabilities, { experimentalApi: true });
  await click(p.els.sessions.children[0]);
  const item = changes ? { type: "fileChange", id: "i1", status: "inProgress", changes } : { type: "commandExecution", id: "i1", status: "inProgress", command: ran ?? "" };
  p.socket.emit({ method: "item/started", params: { threadId: "t1", turnId: "u1", item: { ...item, id: "i0", command: "another", changes: [] } } });
  p.socket.emit({ method: "item/started", params: { threadId: "t1", turnId: "u1", item } });
  p.socket.emit({ id: "s1", method, params });
  const card = p.els.approvals.children[0], read = text(card);
  for (const [label, value] of shown.lines) assert.ok(read.includes(`${label}: ${value}`), `${name}: ${label}\n${read}`);
  for (const word of [shown.command, shown.reason, ...shown.files]) assert.ok(read.includes(word), `${name}: ${word}\n${read}`);
  const buttons = card.children.filter((child) => child.onclick);
  assert.deepEqual(buttons.map((b) => b.textContent), approve ? ["Approve", "Decline"] : ["Decline"], name);
  assert.equal(read.includes(`cannot show (${shown.unshown.join(", ")})`), shown.unshown.length > 0, name);
  assert.equal(read.includes("Answer it in the Ragon app or the terminal."), !approve, name);
  await click(buttons[0]);
  const { seen: _seen, ...answer } = p.socket.sent.at(-1).message.message;
  assert.deepEqual(answer, { id: "s1", result: { decision: approve ? "accept" : "decline" } }, name);
  assert.equal(p.els.approvals.children.length, 0, name);
}
// The files of a change that began before the page opened the session come with the session. What is
// heard of a change after its request does not say what the request was about.
{
  const p = await page({});
  const send = p.socket.send;
  p.socket.send = function (raw) {
    const inner = JSON.parse(raw).message?.message;
    if (inner?.method !== "thread/resume") return send.call(this, raw);
    this.onmessage({ data: JSON.stringify({ answer: JSON.parse(raw).call, result: {} }) });
    this.emit({ id: inner.id, result: { thread: { id: "t1", turns: [{ id: "u1", items: [{ type: "fileChange", id: "i1", status: "inProgress", changes: [{ path: "old.ts", kind: { type: "delete" }, diff: "" }] }] }] } } });
  };
  await click(p.els.sessions.children[0]);
  p.socket.emit({ id: "s1", method: "item/fileChange/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "i1" } });
  assert.match(text(p.els.approvals), /Delete old\.ts[^]*Approve/);
  p.socket.emit({ id: "s2", method: "item/fileChange/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "i3" } });
  assert.doesNotMatch(text(p.els.approvals.children[1]), /Approve/);
  const told = (id, ...changes) => p.socket.emit({ method: "item/started", params: { threadId: "t1", turnId: "u1", item: { type: "fileChange", id, status: "inProgress", changes } } });
  const added = { path: "new.ts", kind: { type: "add" }, diff: "" };
  told("i3", added);
  assert.doesNotMatch(text(p.els.approvals.children[1]), /Approve/);
  p.socket.emit({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: "s2" } });
  told("i2", added);
  p.socket.emit({ id: "s3", method: "item/fileChange/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "i2" } });
  assert.match(text(p.els.approvals.children[1]), /Create new\.ts[^]*Approve/);
  // The change is told again with a part that cannot be read: not even a button from before approves it.
  const stale = p.els.approvals.children[1].children.find((child) => child.textContent === "Approve");
  told("i2", added, { path: "b.ts", kind: { type: "chmod" }, diff: "" });
  assert.doesNotMatch(text(p.els.approvals.children[1]), /Approve/);
  const before = p.socket.sent.length;
  await click(stale);
  assert.equal(p.socket.sent.length, before);
}
// What a card shows and what its answer sends are what the item said when the request came: the cases
// the app's cards are held to as well.
const answers = (p) => p.socket.sent.map((f) => f.message.message).filter((m) => m?.result);
/** The page with its session open, and how a message of a case reaches it. */
async function session() {
  const p = await page({});
  let snapshot = [];
  const send = p.socket.send;
  p.socket.send = function (raw) {
    const inner = JSON.parse(raw).message?.message;
    if (inner?.method !== "thread/resume") return send.call(this, raw);
    this.onmessage({ data: JSON.stringify({ answer: JSON.parse(raw).call, result: {} }) });
    this.emit({ id: inner.id, result: { thread: { id: "t1", turns: [{ id: "u1", items: snapshot }] } } });
  };
  const open = () => click(p.els.sessions.children[0]);
  await open();
  // A snapshot comes with the session, each time it is opened.
  const step = async (message) => {
    if (!message.snapshot) return p.socket.emit(message);
    snapshot = message.snapshot;
    await open();
  };
  const buttons = () => (p.els.approvals.children[0]?.children ?? []).filter((child) => child.onclick);
  return { p, step, buttons, shown: () => text(p.els.approvals) };
}
const APPROVE = ["Approve", "Decline"], REFUSE = ["Decline"];
const named = (buttons) => buttons.map((b) => b.textContent);
for (const { name, steps, request, files, command, approve, waiting, state } of vectors.newest) {
  const now = await session();
  for (const message of steps) await now.step(message);
  now.p.socket.emit({ ...request, id: "s1" });
  for (const word of [...files, command]) assert.ok(now.shown().includes(word), `${name}: ${word}\n${now.shown()}`);
  for (const other of ["Create a.ts", "Delete b.ts"]) assert.ok(files.includes(other) || !now.shown().includes(other), `${name}: ${other}\n${now.shown()}`);
  assert.deepEqual(named(now.buttons()), approve ? APPROVE : REFUSE, name);
  if (!approve) assert.ok(now.shown().includes({ over: "already over", unreadable: "did not say that this step is in progress" }[state] ?? "cannot show"), `${name}\n${now.shown()}`);
  await click(now.buttons()[0]);
  assert.deepEqual(answers(now.p).map(({ id, result }) => ({ id, result })), [{ id: "s1", result: { decision: approve ? "accept" : "decline" } }], name);
  // The request waits while the messages come: later news can only withdraw the approval.
  if (steps.length < 2) continue;
  const late = await session();
  await late.step(steps[0]);
  late.p.socket.emit({ ...request, id: "s1" });
  for (const message of steps.slice(1)) await late.step(message);
  assert.equal(named(late.buttons()).includes("Approve"), waiting, `${name}, while it waits`);
}
for (const { name, before, files, approve, seen, after, passes, waits } of vectors.orders) {
  const open = async () => {
    const s = await session();
    for (const message of before) s.p.socket.emit(message);
    for (const word of files) assert.ok(s.shown().includes(word), `${name}: ${word}\n${s.shown()}`);
    assert.deepEqual(named(s.buttons()), approve ? APPROVE : REFUSE, name);
    return s;
  };
  const drawn = await open();
  await click(drawn.buttons()[0]);
  assert.deepEqual(answers(drawn.p), [approve ? { id: 7, result: { decision: "accept" }, seen } : { ...answers(drawn.p)[0], id: 7, result: { decision: "decline" } }], name);
  // The button of a card from before the news.
  const stale = await open(), first = stale.buttons()[0];
  for (const message of after) stale.p.socket.emit(message);
  if (approve) await click(first);
  assert.deepEqual(answers(stale.p).map((m) => m.result), passes ? [{ decision: "accept" }] : [], `${name}, a card from before`);
  const again = await open();
  for (const message of after) again.p.socket.emit(message);
  if (waits === false) for (const word of after.some((m) => m.method && "id" in m && m.id !== 7) ? [] : files) assert.ok(!again.shown().includes(word), `${name}: ${again.shown()}`);
  else if (passes || !after.some((m) => m.method && "id" in m)) assert.equal(named(again.buttons()).includes("Approve"), passes, `${name}, drawn again`);
}
// A button drawn before a newer message answers for nothing, and a request that comes again with
// anything else under its id takes the place of the one before.
{
  const { p, buttons } = await session();
  const change = (path, type) => ({ path, kind: { type }, diff: "" });
  const list = (itemId, changes) => ({ method: "item/fileChange/patchUpdated", params: { threadId: "t1", turnId: "u1", itemId, changes } });
  const button = (name) => buttons().find((child) => child.textContent === name);
  const params = { threadId: "t1", turnId: "u1", itemId: "g" };
  p.socket.emit({ method: "item/started", params: { threadId: "t1", turnId: "u1", item: { type: "fileChange", id: "g", status: "inProgress", changes: [] } } });
  p.socket.emit(list("g", [change("a.ts", "add")]));
  p.socket.emit({ id: "s1", method: "item/fileChange/requestApproval", params });
  const second = button("Approve");
  p.socket.emit({ id: "s1", method: "item/fileChange/requestApproval", params: { ...params, grantRoot: "/srv" } });
  assert.equal(p.els.approvals.children.length, 1);
  assert.match(text(p.els.approvals), /\/srv/);
  await click(second);
  assert.deepEqual(answers(p), []);
  p.socket.emit({ id: "s1", method: "item/fileChange/requestApproval", params: { ...params, another: true } });
  assert.equal(button("Approve"), undefined);
  assert.match(text(p.els.approvals), /cannot show \(another\)/);
  await click(button("Decline"));
  assert.deepEqual(answers(p).map(({ id, result }) => ({ id, result })), [{ id: "s1", result: { decision: "decline" } }]);
}
// The card of a request whose turn is over: Decline sends nothing, and the card goes.
{
  const { p, buttons } = await session();
  p.socket.emit({ id: "s1", method: "item/commandExecution/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "c", command: "ls" } });
  p.socket.emit({ method: "turn/completed", params: { threadId: "t1", turn: { id: "u1", items: [], status: "completed" } } });
  const no = buttons().find((child) => child.textContent === "Decline");
  if (no) await click(no);
  assert.equal(p.els.approvals.children.length, 0);
  assert.deepEqual(answers(p), []);
}
// However many items came after it, what is known of the item a request waits for stays.
{
  const p = await page({});
  await click(p.els.sessions.children[0]);
  const started = (id, path) => p.socket.emit({ method: "item/started", params: { threadId: "t1", turnId: "u1", item: { type: "fileChange", id, status: "inProgress", changes: [{ path, kind: { type: "add" }, diff: "" }] } } });
  started("f", "a.ts");
  p.socket.emit({ id: "s1", method: "item/fileChange/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "f" } });
  for (let n = 0; n < 1100; n += 1) started(`other-${n}`, "c.ts");
  assert.match(text(p.els.approvals), /Create a\.ts[^]*Approve/);
}
// Nor does a step that is over begin again because many came after it.
{
  const { p, buttons, shown } = await session();
  const told = (method, id, status) => p.socket.emit({ method, params: { threadId: "t1", turnId: "u1", item: { type: "commandExecution", id, status, command: "ls" } } });
  told("item/started", "long", "inProgress");
  for (const id of ["ended", ...Array.from({ length: 300 }, (_, n) => `other-${n}`)]) { told("item/started", id, "inProgress"); told("item/completed", id, "completed"); }
  const ask = (itemId, params) => p.socket.emit({ id: "s1", method: "item/commandExecution/requestApproval", params: { threadId: "t1", turnId: "u1", itemId, ...params } });
  ask("ended", { command: "ls" });
  assert.deepEqual(named(buttons()), REFUSE);
  assert.match(shown(), /already over/);
  told("item/started", "ended", "inProgress");
  ask("ended", { command: "ls", reason: "again" });
  assert.deepEqual(named(buttons()), REFUSE);
  ask("long", { command: "ls" });
  assert.deepEqual(named(buttons()), APPROVE);
  ask("host", { networkApprovalContext: { host: "a.example", protocol: "https" } });
  assert.deepEqual(named(buttons()), APPROVE);
  await click(buttons()[1]);
  assert.deepEqual(answers(p).map((m) => m.result), [{ decision: "decline" }]);
}
console.log("ok");
