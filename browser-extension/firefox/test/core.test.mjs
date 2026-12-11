import test from "node:test";
import assert from "node:assert/strict";
import { checkUrl, parsePairing, parseFrame, Scopes, endpointUrl, COMMANDS } from "../src/core.mjs";

test("urls: only http, https and about:blank", () => {
  for (const u of ["https://example.com/a?b=1", "http://localhost:8080/", "about:blank"]) assert.ok(checkUrl(u).ok, u);
  for (const u of ["about:config", "about:preferences", "about:logins", "moz-extension://x/y.html", "file:///etc/passwd",
    "javascript:alert(1)", "data:text/html,hi", "blob:https://a/b", "view-source:https://a", "resource://gre/x", "chrome://browser/x",
    "ftp://a/b", "https://u:p@example.com/", "https://", "", null, 5, "x".repeat(9000)]) assert.equal(checkUrl(u).ok, false, String(u).slice(0, 40));
});

test("pairing code: exact shape, port range, loopback only", () => {
  const tok = "ab".repeat(32);
  assert.deepEqual(parsePairing(`rgx1.40123.${tok}`), { port: 40123, token: tok });
  for (const c of ["", `rgx1.80.${tok}`, `rgx1.70000.${tok}`, `rgx2.40123.${tok}`, `rgx1.40123.${tok}00`, `rgx1.40123.${tok.toUpperCase()}`,
    `rgx1.40123.${tok}.evil.example`, `evil.example:40123.${tok}`, null, 12]) assert.equal(parsePairing(c), null, String(c).slice(0, 30));
  assert.equal(endpointUrl(40123), "ws://127.0.0.1:40123/ragon-ext");
});

test("frames: schema is closed", () => {
  const ok = parseFrame(JSON.stringify({ id: 1, thread: "t-1", cmd: "navigate", args: { tab: 3, url: "https://a.test/" } }));
  assert.ok(ok.ok);
  assert.ok(parseFrame(JSON.stringify({ id: 2, thread: "t", cmd: "open_scope" })).ok);
  const bad = [
    { id: 1, thread: "t", cmd: "eval", args: {} },
    { id: 1, thread: "t", cmd: "navigate", args: { tab: 3, url: "about:config" } },
    { id: 1, thread: "t", cmd: "navigate", args: { tab: 3, url: "https://a.test/", extra: 1 } },
    { id: 1, thread: "t", cmd: "navigate", args: { tab: -1, url: "https://a.test/" } },
    { id: 1, thread: "../x", cmd: "tabs" },
    { id: 1.5, thread: "t", cmd: "tabs" },
    { id: 1, thread: "t", cmd: "tabs", extra: true },
    { id: 1, thread: "t", cmd: "click", args: { tab: 1, ref: "document.cookie" } },
    { id: 1, thread: "t", cmd: "type", args: { tab: 1, ref: "e1", text: "x".repeat(10001) } },
    { id: 1, thread: "t", cmd: "tabs", args: [] },
    { id: 1, thread: "t", cmd: "__proto__" },
    { id: 1, thread: "t", cmd: "constructor" },
  ];
  for (const f of bad) assert.equal(parseFrame(JSON.stringify(f)).ok, false, JSON.stringify(f).slice(0, 80));
  for (const t of ["", "[]", "null", "{", "x".repeat(1024 * 1024 + 1)]) assert.equal(parseFrame(t).ok, false);
  assert.deepEqual([...COMMANDS].sort(), ["click", "close_scope", "close_tab", "navigate", "open_scope", "open_tab", "snapshot", "tabs", "type"]);
});

test("scopes: a tab belongs to one thread", () => {
  const s = new Scopes();
  s.open("a", 1, 10); s.open("b", 2, 20);
  assert.ok(s.owns("a", 10)); assert.equal(s.owns("a", 20), false); assert.equal(s.owns("zz", 10), false);
  assert.equal(s.ownerOf(20), "b");
  assert.throws(() => s.open("a", 3));
  assert.ok(s.close("a")); assert.equal(s.owns("a", 10), false);
});
