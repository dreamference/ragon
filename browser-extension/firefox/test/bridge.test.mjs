import test from "node:test";
import assert from "node:assert/strict";
import { Bridge, hmacHex } from "../src/bridge.mjs";
import { fakeBrowser, FakeSocket, serverHandshake, settle, subtle, randomHex } from "./sim.mjs";

const TOKEN = "cd".repeat(32);
const CODE = `rgx1.40111.${TOKEN}`;
function make() {
  const api = fakeBrowser();
  const states = [];
  const b = new Bridge({ api, WebSocketImpl: FakeSocket, subtle, randomHex, onState: (s) => states.push(s) });
  return { api, b, states };
}
async function connected() {
  const m = make();
  assert.ok(m.b.connect(CODE));
  const sock = FakeSocket.last;
  assert.equal(sock.url, "ws://127.0.0.1:40111/ragon-ext");
  assert.ok((await serverHandshake(sock, TOKEN)).ok);
  assert.equal(m.b.state, "connected");
  return { ...m, sock };
}
const cmd = async (sock, f) => { const n = sock.out.length; sock.deliver(JSON.stringify(f)); await settle(); await settle(); return JSON.parse(sock.out[n]); };

test("a bad pairing code opens no socket", () => {
  const { b } = make(); FakeSocket.last = null;
  assert.equal(b.connect("rgx1.80.nope"), false);
  assert.equal(FakeSocket.last, null);
});

test("the secret is never sent; the hello carries only a mac", async () => {
  const { sock } = await connected();
  for (const s of sock.out) assert.equal(s.includes(TOKEN), false);
});

test("a server that cannot prove the secret is dropped and nothing runs", async () => {
  const m = make(); m.b.connect(CODE); const sock = FakeSocket.last;
  await serverHandshake(sock, TOKEN, { badMac: true });
  assert.ok(sock.closed); assert.match(m.b.state, /^failed|closed/);
  assert.equal(m.api.log.length, 0);
});

test("a command before the handshake is refused", async () => {
  const m = make(); m.b.connect(CODE); const sock = FakeSocket.last;
  sock.deliver(JSON.stringify({ id: 1, thread: "t", cmd: "open_scope" })); await settle();
  assert.ok(sock.closed); assert.equal(m.api.log.length, 0);
});

test("binary frames and bad frames fail closed", async () => {
  const { sock, b } = await connected();
  sock.deliver("not json"); await settle();
  assert.ok(sock.closed); assert.match(b.state, /^failed|closed/);
});

test("a thread works in its own window; another thread cannot reach its tab", async () => {
  const { sock, api } = await connected();
  const a = await cmd(sock, { id: 1, thread: "a", cmd: "open_scope", args: { url: "https://a.test/" } });
  assert.ok(a.ok, JSON.stringify(a));
  const b = await cmd(sock, { id: 2, thread: "b", cmd: "open_scope" });
  const aTab = a.result.tabs[0], bTab = b.result.tabs[0];
  assert.equal((await cmd(sock, { id: 3, thread: "a", cmd: "navigate", args: { tab: aTab, url: "https://a.test/x" } })).ok, true);
  const cross = await cmd(sock, { id: 4, thread: "a", cmd: "navigate", args: { tab: bTab, url: "https://a.test/x" } });
  assert.equal(cross.ok, false); assert.match(cross.error, /not in this thread/);
  assert.equal(api.log.filter((l) => l[0] === "tabs.update").length, 1);
  // a tab the user opened (not in any scope) is unreachable too
  const user = await cmd(sock, { id: 5, thread: "a", cmd: "snapshot", args: { tab: 9999 } });
  assert.equal(user.ok, false);
  assert.equal(api.log.some((l) => l[0] === "executeScript"), false);
});

test("a command for a thread with no scope is refused", async () => {
  const { sock } = await connected();
  const r = await cmd(sock, { id: 1, thread: "x", cmd: "tabs" });
  assert.equal(r.ok, false);
});

test("snapshot results are marked untrusted and injected into the agent tab only", async () => {
  const { sock, api } = await connected();
  const o = await cmd(sock, { id: 1, thread: "a", cmd: "open_scope", args: { url: "https://a.test/" } });
  const tab = o.result.tabs[0];
  const s = await cmd(sock, { id: 2, thread: "a", cmd: "snapshot", args: { tab } });
  assert.ok(s.ok); assert.equal(s.result.untrusted, true);
  assert.deepEqual(api.log.filter((l) => l[0] === "executeScript"), [["executeScript", tab, "src/content.js"]]);
});

test("a tab showing an internal page is not scripted", async () => {
  const { sock, api } = await connected();
  const o = await cmd(sock, { id: 1, thread: "a", cmd: "open_scope" }); // about:blank is allowed
  const tab = o.result.tabs[0];
  api.tabsMap.get(tab).url = "about:logins";
  const s = await cmd(sock, { id: 2, thread: "a", cmd: "snapshot", args: { tab } });
  assert.equal(s.ok, false); assert.equal(api.log.some((l) => l[0] === "executeScript"), false);
});

test("a redirect of an agent tab to an internal page blanks it and reports", async () => {
  const { sock, api } = await connected();
  const o = await cmd(sock, { id: 1, thread: "a", cmd: "open_scope", args: { url: "https://a.test/" } });
  const tab = o.result.tabs[0];
  api.ev.updated.fire(tab, { url: "about:config" }, {});
  await settle();
  assert.ok(api.log.some((l) => l[0] === "tabs.update" && l[2] === "about:blank"));
  assert.ok(sock.out.map((s) => JSON.parse(s)).some((m) => m.event === "navigation_refused"));
  // the user's own tab changing url is ignored
  const n = api.log.length; api.ev.updated.fire(4242, { url: "about:config" }, {}); await settle();
  assert.equal(api.log.length, n);
});

test("pop-ups: one adopted per command, the rest closed", async () => {
  const { sock, api } = await connected();
  const o = await cmd(sock, { id: 1, thread: "a", cmd: "open_scope", args: { url: "https://a.test/" } });
  const tab = o.result.tabs[0];
  await cmd(sock, { id: 2, thread: "a", cmd: "tabs" });
  api.ev.created.fire({ id: 501, openerTabId: tab }); api.ev.created.fire({ id: 502, openerTabId: tab });
  await settle();
  assert.ok(sock.out.map((s) => JSON.parse(s)).some((m) => m.event === "popup_adopted" && m.tab === 501));
  assert.ok(api.log.some((l) => l[0] === "tabs.remove" && l[1] === 502));
  assert.equal(api.log.some((l) => l[0] === "tabs.remove" && l[1] === 501), false);
  // an unrelated user tab is left alone
  const n = api.log.length; api.ev.created.fire({ id: 600 }); api.ev.created.fire({ id: 601, openerTabId: 9 }); await settle();
  assert.equal(api.log.length, n);
});

test("losing the link closes every agent window", async () => {
  const { sock, api, b } = await connected();
  await cmd(sock, { id: 1, thread: "a", cmd: "open_scope" });
  await cmd(sock, { id: 2, thread: "b", cmd: "open_scope" });
  sock.close(); await settle();
  assert.equal(api.log.filter((l) => l[0] === "windows.remove").length, 2);
  assert.deepEqual(b.scopes.threads(), []);
});

test("a stale socket cannot drive a newer link", async () => {
  const { sock, b } = await connected();
  b.connect(CODE); const newer = FakeSocket.last;
  assert.notEqual(newer, sock);
  sock.deliver(JSON.stringify({ id: 1, thread: "a", cmd: "open_scope" })); await settle();
  assert.equal(sock.out.length > 1 && JSON.parse(sock.out.at(-1)).id === 1, false);
});

test("the mac agrees with the server's (same vector as ext_bridge.rs)", async () => {
  const token = "0123456789abcdef".repeat(4);
  assert.equal(await hmacHex(subtle, token, `ext|${"11".repeat(16)}|${"22".repeat(16)}`), "d394a6990283e1625edc2568a9b0b534ed27da382d15150d59d0f8120f034c5a");
});
