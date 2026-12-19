"use strict";
// The phone page: sessions, attach, approvals and a cloud task. Sessions travel on /ws, the relay
// every tab uses (through the primary the router lists every node's sessions); the cloud task is
// one POST. Text is only ever put in with textContent.
(function () {
  const $ = (id) => document.getElementById(id);
  const APPROVALS = ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];
  let ws = null, calls = 1, rpc = 1, thread = null;
  const waiting = new Map(), pending = new Map();
  // Everything the node sends is filed by thread id: a log and the approvals still waiting. Only the
  // attached thread is drawn, so an event of one session never shows under another's title.
  const logs = new Map(), approvals = new Map();
  const threadOf = (m) => { const p = m.params || {}; return p.threadId || (p.thread && p.thread.id) || ""; };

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
      const t = threadOf(m);
      if (!approvals.has(t)) approvals.set(t, new Map());
      approvals.get(t).set(m.id, m);
      if (t && t === thread) showApproval(m);
      else say($("route"), "An approval is waiting in another session.");
    } else if (m.method === "item/agentMessage/delta" && m.params) {
      const t = threadOf(m);
      if (!t) return;
      logs.set(t, (logs.get(t) || "") + (m.params.delta || ""));
      if (t === thread) $("log").textContent = logs.get(t);
    }
  }
  function connect() {
    return new Promise((resolve, reject) => {
      const scheme = location.protocol === "https:" ? "wss:" : "ws:";
      ws = new WebSocket(scheme + "//" + location.host + "/ws");
      ws.onerror = () => reject(new Error("no connection"));
      ws.onclose = () => {
        ws = null;
        for (const [, w] of waiting) w.reject(new Error("disconnected"));
        waiting.clear();
        say($("route"), "Disconnected: pending approvals are still waiting; reload to answer them.");
      };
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
    const note = document.createElement("div"); note.className = "note";
    // The card stays until the node confirmed the answer; a refusal or a dropped connection is shown on it.
    const answer = async (decision) => {
      yes.disabled = no.disabled = true; say(note, "Sending...");
      try {
        if (!ws) throw new Error("disconnected");
        await call({ type: "work/send", message: { id: message.id, result: { decision } } });
        const t = threadOf(message);
        if (approvals.has(t)) approvals.get(t).delete(message.id);
        box.remove();
      } catch (e) {
        yes.disabled = no.disabled = false;
        say(note, "Not sent: " + (e && e.message ? e.message : "refused") + ". The approval is still waiting.");
      }
    };
    yes.onclick = () => answer("accept"); no.onclick = () => answer("decline");
    box.append(what, yes, no, note); $("approvals").append(box);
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
    thread = id; $("open").hidden = false; say($("title"), name);
    say($("log"), logs.get(id) || ""); $("approvals").textContent = "";
    for (const m of (approvals.get(id) || new Map()).values()) showApproval(m);
  }
  async function speak() {
    const text = $("say").value.trim();
    if (!thread || !text) return;
    await send("turn/start", { threadId: thread, input: [{ type: "text", text }] });
    $("say").value = "";
  }
  async function task() {
    const body = { environment_id: $("env").value.trim(), branch: $("branch").value.trim() || "main", prompt: $("prompt").value };
    const r = await fetch("/api/phone/cloud-task", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok || j?.error != null) {
      const why = typeof j?.error === "string" ? j.error : j?.error?.message;
      say($("taskout"), (r.status === 429 ? "Too many tasks. " : "") + (why || "Refused"));
      return;
    }
    const valid = (v) => typeof v === "string" && /^[A-Za-z0-9._:-]{1,200}$/.test(v);
    const id = valid(j?.task?.id) ? j.task.id : j?.id;
    say($("taskout"), valid(id) ? "Started: " + id : "The primary's answer had no task id.");
  }
  async function start() {
    const r = await fetch("/api/phone/route");
    if (!r.ok) { say($("route"), "Sign in first."); return; }
    const j = await r.json().catch(() => null);
    if (!["lan", "overlay", "internet"].includes(j?.route)) {
      say($("route"), "Cannot determine the connection route.");
      return;
    }
    say($("route"), "Connected by " + j.route);
    // The internet route shows the risk sentence the node sends and nothing opens without it.
    if (j.route === "internet") {
      if (typeof j.risk !== "string" || !j.risk.trim()) { say($("route"), "The internet route cannot be used: no risk notice."); return; }
      say($("risk"), j.risk);
      $("risk").hidden = false;
    }
    $("refresh").onclick = () => sessions().catch((e) => say($("route"), e.message));
    $("send").onclick = () => speak().catch((e) => say($("route"), e.message));
    $("task").onclick = () => task().catch((e) => say($("taskout"), e.message));
    sessions().catch((e) => say($("route"), e.message));
  }
  start();
})();
