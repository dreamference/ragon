"use strict";
// The phone page: sessions, attach, approvals and a cloud task. Sessions travel on /ws, the relay
// every tab uses (through the primary the router lists every node's sessions); the cloud task is
// one POST. Text is only ever put in with textContent.
(function () {
  const $ = (id) => document.getElementById(id);
  const APPROVALS = ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];
  let ws = null, calls = 1, rpc = 1, thread = null, turn = null, csrf = null;
  const waiting = new Map(), pending = new Map();

  // The session's token on the public route (PW-32): a browser sets no header on a socket, so it
  // travels as a subprotocol there and as a header on every request that changes something. The
  // LAN page has no such route (404), and then nothing is sent.
  async function token() {
    try {
      const r = await fetch("/auth/csrf", { credentials: "same-origin" });
      csrf = r.ok ? ((await r.json()).csrf || null) : null;
    } catch (_) { csrf = null; }
  }
  function say(node, text) { node.textContent = text; }
  // One frame of the relay's tab protocol: {call, message} out, {answer, result|error} back.
  function call(message) {
    const call = calls++;
    return new Promise((resolve, reject) => {
      waiting.set(call, { resolve, reject });
      ws.send(JSON.stringify({ call, message }));
    });
  }
  // One app-server request, answered by the app-server's message with the same id.
  function send(method, params) {
    const id = rpc++;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      call({ type: "work/send", message: { id, method, params } }).catch((e) => { pending.delete(id); reject(e); });
    });
  }
  function onMessage(m) {
    if (m.id !== undefined && !m.method && pending.has(m.id)) {
      const w = pending.get(m.id); pending.delete(m.id);
      m.error ? w.reject(new Error(m.error.message || "refused")) : w.resolve(m.result);
    } else if (APPROVALS.includes(m.method) && m.id !== undefined) {
      showApproval(m);
    } else if (m.method === "turn/started" && m.params && m.params.threadId === thread) {
      turn = (m.params.turn || {}).id || null; $("stop").hidden = !turn;
    } else if (m.method === "turn/completed" && m.params && m.params.threadId === thread) {
      turn = null; $("stop").hidden = true;
    } else if (m.method === "item/agentMessage/delta" && m.params) {
      $("log").textContent += m.params.delta || "";
    }
  }
  function connect() {
    return new Promise((resolve, reject) => {
      const scheme = location.protocol === "https:" ? "wss:" : "ws:";
      ws = csrf
        ? new WebSocket(scheme + "//" + location.host + "/ws", ["ragon-csrf." + csrf])
        : new WebSocket(scheme + "//" + location.host + "/ws");
      ws.onerror = () => reject(new Error("no connection"));
      ws.onclose = () => { ws = null; };
      ws.onmessage = (event) => {
        let f; try { f = JSON.parse(event.data); } catch (_) { return; }
        if (f.answer !== undefined && waiting.has(f.answer)) {
          const w = waiting.get(f.answer); waiting.delete(f.answer);
          f.error ? w.reject(new Error(f.error)) : w.resolve(f.result);
        } else if (f.event && f.event.channel === "work://message") {
          onMessage(f.event.payload || {});
        }
      };
      ws.onopen = async () => {
        try {
          await call({ type: "work/start" });
          await send("initialize", { clientInfo: { name: "ragon-phone", title: "Ragon phone page", version: "1" } });
          await call({ type: "work/send", message: { method: "initialized" } });
          resolve();
        } catch (e) { reject(e); }
      };
    });
  }
  async function ready() { if (!ws) await connect(); }

  function showApproval(message) {
    const box = document.createElement("div"); box.className = "card";
    const what = document.createElement("div");
    const p = message.params || {};
    say(what, p.command || p.reason || message.method);
    const yes = document.createElement("button"); say(yes, "Approve");
    const no = document.createElement("button"); say(no, "Decline"); no.className = "no";
    const answer = (decision) => { call({ type: "work/send", message: { id: message.id, result: { decision } } }).catch(() => {}); box.remove(); };
    yes.onclick = () => answer("accept"); no.onclick = () => answer("decline");
    box.append(what, yes, no); $("approvals").append(box);
  }

  async function sessions() {
    await ready();
    const out = await send("thread/list", { limit: 30 });
    const list = $("sessions"); list.textContent = "";
    for (const t of (out.data || [])) {
      const b = document.createElement("button");
      say(b, (t.preview || t.id || "session").slice(0, 80));
      b.onclick = () => attach(t.id, b.textContent);
      list.append(b);
    }
  }
  async function attach(id, name) {
    await ready();
    await send("thread/resume", { threadId: id });
    thread = id; turn = null; $("stop").hidden = true; $("open").hidden = false; say($("title"), name); say($("log"), "");
    // A turn already running in the attached session (started on another listener or before a
    // reconnect) is the active one: the newest turn tells, so it can be interrupted from here.
    const out = await send("thread/turns/list", { threadId: id, limit: 1, sortDirection: "desc" });
    const last = out && out.data && out.data[0];
    if (thread === id && last && last.status === "inProgress" && !turn) { turn = last.id || null; $("stop").hidden = !turn; }
  }
  async function speak() {
    const text = $("say").value.trim();
    if (!thread || !text) return;
    const out = await send("turn/start", { threadId: thread, input: [{ type: "text", text }] });
    const started = out && out.turn && out.turn.id;
    if (started) { turn = started; $("stop").hidden = false; }
    $("say").value = "";
  }
  // Interrupts the active turn of the attached session; nothing is sent when there is none.
  async function interrupt() {
    if (!thread || !turn) return;
    await send("turn/interrupt", { threadId: thread, turnId: turn });
  }
  async function task() {
    const body = { environment_id: $("env").value.trim(), branch: $("branch").value.trim() || "main", prompt: $("prompt").value };
    const headers = { "content-type": "application/json" };
    if (csrf) headers["x-ragon-csrf"] = csrf;
    const r = await fetch("/api/phone/cloud-task", { method: "POST", headers, body: JSON.stringify(body) });
    const j = await r.json().catch(() => ({}));
    say($("taskout"), r.ok ? "Started: " + (j.id || j.task_id || "ok") : (j.error || "Refused"));
  }
  async function start() {
    const r = await fetch("/api/phone/route");
    if (!r.ok) { say($("route"), "Sign in first."); return; }
    const j = await r.json();
    await token();
    say($("route"), "Connected by " + j.route);
    $("risk").hidden = j.route !== "internet";
    $("refresh").onclick = () => sessions().catch((e) => say($("route"), e.message));
    $("stop").onclick = () => interrupt().catch((e) => say($("route"), e.message));
    $("send").onclick = () => speak().catch((e) => say($("route"), e.message));
    $("task").onclick = () => task().catch((e) => say($("taskout"), e.message));
    sessions().catch((e) => say($("route"), e.message));
  }
  start();
})();
