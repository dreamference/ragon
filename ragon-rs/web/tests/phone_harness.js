// Runs static/phone.js against stand-ins for the page, the sockets and fetch (no network) and
// prints what the page sent as one JSON object. Arguments: the script's path, then the answer of
// `/auth/csrf`: a token, or "none" for a route that has no such path (the LAN page). An optional
// third argument, "running", makes the attached session's newest turn run already (turn-7): the
// page then offers the interrupt at once and never starts a turn itself; "idle" is its opposite.
"use strict";
const fs = require("fs");
const [file, csrf, mode] = process.argv.slice(2);
const nodes = {};
function node(id) {
  return nodes[id] || (nodes[id] = {
    id, textContent: "", value: "", hidden: false, className: "", children: [], onclick: null,
    append(...c) { this.children.push(...c); }, remove() { this.removed = true; },
  });
}
let socket, answerStart;
const seen = { sockets: [], frames: [], fetches: [] };
class FakeSocket {
  constructor(url, protocols) {
    socket = this; this.url = url; this.protocols = protocols === undefined ? null : protocols; seen.sockets.push({ url, protocols: this.protocols });
    setTimeout(() => this.onopen && this.onopen(), 0);
  }
  send(text) {
    const f = JSON.parse(text); seen.frames.push(f);
    setTimeout(() => {
      this.onmessage({ data: JSON.stringify({ answer: f.call, result: null }) });
      const m = f.message && f.message.message;
      if (m && m.id !== undefined && m.method) {
        let result = {};
        if (m.method === "thread/list") result = { data: [{ id: "t1", preview: "first" }, ...(mode === "switch" ? [{ id: "t2", preview: "second" }] : [])] };
        if (m.method === "thread/turns/list") result = { data: (mode === "running" || (mode === "switch" && m.params.threadId === "t2")) ? [{ id: "turn-7", status: "inProgress" }] : [] };
        if (m.method === "turn/start") result = { turn: { id: "turn-9" } };
        const answer = () => this.onmessage({ data: JSON.stringify({ event: { channel: "work://message", payload: { id: m.id, result } } }) });
        if (["switch", "ended", "older"].includes(mode) && m.method === "turn/start") answerStart = answer; else answer();
      }
    }, 0);
  }
}
const sandbox = {
  document: { getElementById: node, createElement: () => node("x" + Math.random()) },
  location: { protocol: "https:", host: "node.example.org" },
  WebSocket: FakeSocket,
  fetch: async (url, init = {}) => {
    seen.fetches.push({ url, method: init.method || "GET", headers: init.headers || {} });
    const reply = (status, data) => new Response(JSON.stringify(data), { status });
    if (url === "/api/phone/route") return reply(200, { route: csrf === "none" ? "lan" : "internet" });
    if (url === "/auth/csrf") return csrf === "none" || mode === "missing-token" ? reply(404, {}) : reply(200, { csrf });
    if (mode === "oversized") {
      const chunk = new Uint8Array(1 << 19);
      return new Response(new ReadableStream({
        pull(c) { c.enqueue(chunk); },
        cancel() { seen.cancelled = true; },
      }));
    }
    return reply(200, { id: "task-1" });
  },
  setTimeout, console, TextDecoder,
};
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
(async () => {
  new Function(...Object.keys(sandbox), fs.readFileSync(file, "utf8"))(...Object.values(sandbox));
  await wait(50);
  if (mode === "missing-token") {
    console.log(JSON.stringify({ ...seen, route: node("route").textContent }));
    return;
  }
  const sessions = node("sessions").children;
  if (sessions.length) { sessions[0].onclick(); await wait(50); }
  if (mode !== "running" && mode !== "idle") { node("say").value = "hello"; node("send").onclick(); await wait(50); }
  if (mode === "switch") {
    await sessions[1].onclick();
    answerStart();
    await wait(0);
    socket.onmessage({ data: JSON.stringify({ event: { channel: "work://message", payload: {
      method: "turn/completed", params: { threadId: "t2", turn: { id: "previous" } }
    } } }) });
  }
  if (mode === "ended" || mode === "older") {
    socket.onmessage({ data: JSON.stringify({ event: { channel: "work://message", payload: {
      method: "turn/completed", params: { threadId: "t1", turn: { id: mode === "ended" ? "turn-9" : "older-turn" } }
    } } }) });
    answerStart();
    await wait(0);
  }
  const stopShown = node("stop").hidden === false;
  node("stop").onclick(); await wait(50);
  node("env").value = "env-1"; node("prompt").value = "go"; node("task").onclick(); await wait(50);
  console.log(JSON.stringify({ ...seen, stopShown, taskout: node("taskout").textContent, sessions: sessions.length }));
})();
