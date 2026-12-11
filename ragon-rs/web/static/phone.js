"use strict";
// The phone page: sessions, attach, approvals and a cloud task. Sessions travel on /ws, the relay
// every tab uses (through the primary the router lists every node's sessions); the cloud task is
// one POST. Text is only ever put in with textContent.
(function () {
  const $ = (id) => document.getElementById(id);
  const APPROVALS = ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];
  let ws = null, calls = 1, rpc = 1, thread = null, turn = null, csrf = null;
  const MAX_PENDING = 256, MAX_BODY = 1 << 20;
  let selection = 0, awaitingTurn = null, connection = null;
  const waiting = new Map(), pending = new Map();

  async function body(response) {
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let size = 0, text = "";
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) return JSON.parse(text + decoder.decode());
        size += value.byteLength;
        if (size > MAX_BODY) {
          await reader.cancel();
          throw new Error("Response is too large.");
        }
        text += decoder.decode(value, { stream: true });
      }
    } finally { reader.releaseLock(); }
  }

  // The session's token on the public route (PW-32): a browser sets no header on a socket, so it
  // travels as a subprotocol there and as a header on every request that changes something. The
  // LAN page has no such route (404), and then nothing is sent.
  async function token() {
    try {
      const r = await fetch("/auth/csrf", { credentials: "same-origin" });
      csrf = r.ok ? ((await body(r)).csrf || null) : null;
    } catch (_) { csrf = null; }
  }
  function say(node, text) { node.textContent = text; }
  // One frame of the relay's tab protocol: {call, message} out, {answer, result|error} back.
  function call(message) {
    if (waiting.size >= MAX_PENDING) return Promise.reject(new Error("Too many pending calls."));
    const call = calls++;
    return new Promise((resolve, reject) => {
      waiting.set(call, { resolve, reject });
      try { ws.send(JSON.stringify({ call, message })); }
      catch (err) { waiting.delete(call); reject(err); }
    });
  }
  // One app-server request, answered by the app-server's message with the same id.
  function send(method, params) {
    if (pending.size >= MAX_PENDING) return Promise.reject(new Error("Too many pending requests."));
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
    } else if (thread && m.params && m.params.threadId === thread) {
      const id = m.params.turn && m.params.turn.id;
      if (APPROVALS.includes(m.method) && m.id !== undefined) {
        if ($("approvals").children.length >= MAX_PENDING) { ws.close(); return; }
        showApproval(m);
      } else if (m.method === "turn/started" && id) {
        awaitingTurn = null; turn = id; $("stop").hidden = false;
      } else if (m.method === "turn/completed" && id) {
        if (id === turn) { turn = null; $("stop").hidden = true; }
        if (awaitingTurn) {
          if (awaitingTurn.size < MAX_PENDING) awaitingTurn.add(id);
          else awaitingTurn = null;
        }
      } else if (m.method === "item/agentMessage/delta" && typeof m.params.delta === "string") {
        $("log").textContent = ($("log").textContent + m.params.delta).slice(-MAX_BODY);
      }
    }
  }
  function connect() {
    return new Promise((resolve, reject) => {
      const scheme = location.protocol === "https:" ? "wss:" : "ws:";
      ws = csrf
        ? new WebSocket(scheme + "//" + location.host + "/ws", ["ragon-csrf." + csrf])
        : new WebSocket(scheme + "//" + location.host + "/ws");
      ws.onerror = () => reject(new Error("no connection"));
      ws.onclose = () => {
        const error = new Error("Connection closed.");
        for (const map of [waiting, pending]) {
          for (const entry of map.values()) entry.reject(error);
          map.clear();
        }
        ws = null; connection = null; clearSelection(); reject(error);
      };
      ws.onmessage = (event) => {
        if (typeof event.data !== "string" || event.data.length > MAX_BODY) { ws.close(); return; }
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
  function ready() { return connection || (connection = connect()); }

  function showApproval(message) {
    const box = document.createElement("div"); box.className = "card";
    const what = document.createElement("div");
    const p = message.params || {};
    say(what, p.command || p.reason || message.method);
    const yes = document.createElement("button"); say(yes, "Approve");
    const no = document.createElement("button"); say(no, "Decline"); no.className = "no";
    const origin = selection;
    const answer = (decision) => { if (selection !== origin) return; call({ type: "work/send", message: { id: message.id, result: { decision } } }).catch(() => {}); box.remove(); };
    yes.onclick = () => answer("accept"); no.onclick = () => answer("decline");
    box.append(what, yes, no); $("approvals").append(box);
  }

  async function sessions() {
    await ready();
    const out = await send("thread/list", { limit: 30 });
    const list = $("sessions"); list.textContent = "";
    for (const t of (out.data || []).slice(0, 30)) {
      const b = document.createElement("button");
      say(b, (t.preview || t.id || "session").slice(0, 80));
      b.onclick = () => attach(t.id, b.textContent).catch((e) => say($("route"), e.message));
      list.append(b);
    }
  }
  function clearSelection() {
    selection++; awaitingTurn = null; thread = null; turn = null;
    $("approvals").textContent = ""; $("log").textContent = "";
    $("stop").hidden = true; $("open").hidden = true;
  }
  async function attach(id, name) {
    clearSelection();
    const origin = selection;
    await ready();
    if (origin !== selection) return;
    // The relay can deliver an approval while resume is pending.
    thread = id;
    try { await send("thread/resume", { threadId: id }); }
    catch (e) { if (origin === selection) clearSelection(); throw e; }
    if (origin !== selection) return;
    $("open").hidden = false; say($("title"), name);
    await readTurn(async () => {
      const out = await send("thread/turns/list", { threadId: id, limit: 1, sortDirection: "desc" });
      const last = out && out.data && out.data[0];
      return !turn && last && last.status === "inProgress" && last.id;
    });
  }
  // Only the most recent lookup for this selection may set the active turn. Completions
  // received before its reply invalidate exactly the turn they name.
  async function readTurn(request) {
    const ended = new Set();
    awaitingTurn = ended;
    try {
      const id = await request();
      if (awaitingTurn === ended && id && !ended.has(id)) { turn = id; $("stop").hidden = false; }
    } finally { if (awaitingTurn === ended) awaitingTurn = null; }
  }
  async function speak() {
    const text = $("say").value.trim();
    if (!thread || !text) return;
    const origin = selection;
    await readTurn(async () => {
      const out = await send("turn/start", { threadId: thread, input: [{ type: "text", text }] });
      return out && out.turn && out.turn.id;
    });
    if (origin !== selection) return;
    if ($("say").value.trim() === text) $("say").value = "";
  }
  // Interrupts the active turn of the attached session; nothing is sent when there is none.
  async function interrupt() {
    if (!thread || !turn) return;
    await send("turn/interrupt", { threadId: thread, turnId: turn });
  }
  async function task() {
    const request = { environment_id: $("env").value.trim(), branch: $("branch").value.trim() || "main", prompt: $("prompt").value };
    const headers = { "content-type": "application/json" };
    if (csrf) headers["x-ragon-csrf"] = csrf;
    const r = await fetch("/api/phone/cloud-task", { method: "POST", headers, body: JSON.stringify(request) });
    const j = await body(r);
    const id = j && (j.id || j.task_id || (j.task && j.task.id));
    if (r.ok) say($("taskout"), id ? "Started: " + id : "Task status unknown.");
    else say($("taskout"), (j && j.error) || "Refused");
  }
  async function start() {
    const r = await fetch("/api/phone/route");
    if (!r.ok) { say($("route"), "Sign in first."); return; }
    const j = await body(r);
    await token();
    if (j.route === "internet" && !csrf) { say($("route"), "Sign in first."); return; }
    say($("route"), "Connected by " + j.route);
    $("risk").hidden = j.route !== "internet";
    $("refresh").onclick = () => sessions().catch((e) => say($("route"), e.message));
    $("stop").onclick = () => interrupt().catch((e) => say($("route"), e.message));
    $("send").onclick = () => speak().catch((e) => say($("route"), e.message));
    $("task").onclick = () => task().catch((e) => say($("taskout"), e.message));
    sessions().catch((e) => say($("route"), e.message));
  }
  start().catch((e) => say($("route"), e.message));
})();
