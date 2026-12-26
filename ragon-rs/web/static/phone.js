"use strict";
// The phone page: sessions, attach, approvals and a cloud task. Sessions travel on /ws, the relay
// every tab uses (through the primary the router lists every node's sessions); the cloud task is
// one POST. Text is only ever put in with textContent.
(function () {
  const $ = (id) => document.getElementById(id);
  const APPROVALS = ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];
  // The agent's other questions: this page has no form for them, so it says that the session waits.
  const ELSEWHERE = ["item/permissions/requestApproval", "item/tool/requestUserInput", "mcpServer/elicitation/request"];
  const MAX_FRAME = 1 << 20, MAX_THREADS = 64, MAX_PENDING = 128, MAX_LOG = 64 << 10;
  let connection = null, stopped = "";
  // The public front's CSRF value: it goes with everything that changes something and, as a
  // subprotocol, with the socket. The other routes have none.
  let csrf = null;
  const signed = (headers = {}) => (csrf === null ? headers : { ...headers, "x-ragon-csrf": csrf });
  let ws = null, calls = 1, rpc = 1, thread = null;
  const waiting = new Map(), pending = new Map();
  // Everything the node sends is filed by thread id: a log and the approvals still waiting. Only the
  // attached thread is drawn, so an event of one session never shows under another's title.
  const logs = new Map(), approvals = new Map();
  // Notifications: off until the user switches them on here. This node pushes them to the browser, so
  // they reach a suspended or closed page (phone_push.rs, phone-sw.js). A browser without push gets
  // the ones the page itself raises from its own socket while it runs in the background.
  const NOTIFY_KEY = "ragon-phone-notify", THREAD = /^[A-Za-z0-9._:-]{1,200}$/;
  const names = new Map();
  let notifying = false, worker = null, pushed = false;
  // The linked computer this page is open on, from its address; null for this node.
  let host = null;
  const address = () => {
    const m = /^#(?:host=([^&]+)&)?thread=([^&]+)$/.exec(location.hash || "");
    return m && THREAD.test(m[2]) && (m[1] === undefined || THREAD.test(m[1])) ? { host: m[1] ?? null, thread: m[2] } : null;
  };
  const threadOf = (m) => { const p = m.params || {}; return p.threadId || (p.thread && p.thread.id) || ""; };

  function say(node, text) { node.textContent = text; }
  // One frame of the relay's tab protocol: {call, message} out, {answer, result|error} back.
  function call(message) {
    if (!ws || stopped) return Promise.reject(new Error("disconnected"));
    if (waiting.size >= MAX_PENDING || !Number.isSafeInteger(calls)) return Promise.reject(new Error("too many relay calls"));
    const call = calls++;
    return new Promise((resolve, reject) => {
      waiting.set(call, { resolve, reject });
      try { ws.send(JSON.stringify({ call, message })); }
      catch (error) { waiting.delete(call); reject(error); }
    });
  }
  // One app-server request, answered by the app-server's message with the same id.
  function send(method, params) {
    if (pending.size >= MAX_PENDING || !Number.isSafeInteger(rpc)) return Promise.reject(new Error("too many requests"));
    const id = rpc++;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      call({ type: "work/send", message: { id, method, params } }).catch((e) => { pending.delete(id); reject(e); });
    });
  }
  const canNotify = () => notifying && !pushed && worker && document.hidden && Notification.permission === "granted";
  async function notificationsAllowed() {
    const r = await fetch("/api/phone/route", { cache: "no-store" });
    return r.ok && (await jsonOr(r, null))?.notifications === true;
  }
  // Whether the node lets this browser open a session on `on` (null: this node) now.
  async function mayOpen(on) {
    if (!await notificationsAllowed()) return false;
    if (on === null) return true;
    const r = await fetch("/api/phone/push?host=" + encodeURIComponent(on), { cache: "no-store" });
    return r.ok && (await jsonOr(r, null))?.allowed === true;
  }
  async function notify(kind, id) {
    if (!canNotify()) return;
    if (typeof id !== "string" || !THREAD.test(id)) return;
    try {
      if (!await notificationsAllowed() || !canNotify()) return;
      const body = kind === "approval" ? "An approval is waiting." : "A turn finished.";
      await worker.showNotification("Ragon", { body, tag: [kind, host || "", id].join("|"), renotify: true, data: { host, thread: id } });
    } catch { say($("notifyout"), "Could not show the notification."); }
  }
  // A tap on a notification opens exactly the computer and the thread it names, or nothing.
  async function open(id, on) {
    if (typeof id !== "string" || !THREAD.test(id) || (on !== null && !(typeof on === "string" && THREAD.test(on)))) return;
    try {
      if (localStorage.getItem(NOTIFY_KEY) !== "on" || !await mayOpen(on)) {
        say($("route"), "That session cannot be opened from this device now.");
        return;
      }
      if (stopped || on !== host) {
        // This page's socket is gone, or is another computer's: load the page again at the address.
        location.hash = "#" + (on === null ? "" : "host=" + on + "&") + "thread=" + id;
        location.reload();
        return;
      }
      await attach(id, names.get(id) || id);
    } catch (e) { say($("route"), e.message); }
  }
  function showSwitch() {
    say($("notify"), notifying ? "Stop notifying me" : "Notify me when a session needs me");
  }
  // The permission question is asked only from the button.
  async function subscribe(ask) {
    if (!await notificationsAllowed()) throw new Error("Remote session notifications are disabled.");
    if (ask && Notification.permission !== "granted") await Notification.requestPermission();
    if (Notification.permission !== "granted") throw new Error("Notifications are blocked in this browser.");
    await navigator.serviceWorker.register("/phone-sw.js", { scope: "/phone" });
    worker = await navigator.serviceWorker.ready;
    notifying = true;
    await push();
  }
  // Gives this browser's push subscription to the node, which forgets it when it restarts.
  async function push() {
    pushed = false;
    if (!worker.pushManager) return say($("notifyout"), "This browser notifies only while this page runs in the background.");
    try {
      const r = await fetch("/api/phone/push", { cache: "no-store" });
      const key = r.ok ? (await jsonOr(r, null))?.key : null;
      if (typeof key !== "string") throw new Error("the node gave no key");
      const bytes = Uint8Array.from(atob(key.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
      let mine = await worker.pushManager.getSubscription();
      const old = mine && new Uint8Array(mine.options.applicationServerKey || []);
      if (mine && (old.length !== bytes.length || old.some((b, i) => b !== bytes[i]))) { await mine.unsubscribe(); mine = null; }
      mine ||= await worker.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: bytes });
      const kept = await fetch("/api/phone/push", { method: "POST", headers: signed({ "content-type": "application/json" }), body: JSON.stringify(mine) });
      if (!kept.ok) throw new Error((await jsonOr(kept, null))?.error || "the node refused");
      pushed = true;
    } catch (e) {
      say($("notifyout"), "Only while this page runs in the background: " + e.message);
    }
  }
  async function unsubscribe() {
    notifying = pushed = false;
    localStorage.removeItem(NOTIFY_KEY);
    const told = await fetch("/api/phone/push", { method: "DELETE", headers: signed() }).then((r) => r.ok, () => false);
    // Without its subscription the browser takes no push, whatever the node still holds.
    const ended = worker?.pushManager ? await worker.pushManager.getSubscription().then((mine) => !mine || mine.unsubscribe()) : true;
    if (!told && !ended) throw new Error("Could not switch the notifications off. Try again.");
  }
  function notifications() {
    if (typeof Notification === "undefined" || typeof navigator === "undefined" || !navigator.serviceWorker) {
      $("notify").hidden = true;
      say($("notifyout"), "Notifications need a browser that supports them, on an https address.");
      return;
    }
    $("notify").hidden = false;
    navigator.serviceWorker.addEventListener("message", (event) => {
      if (event.data?.type === "ragon-open") open(event.data.thread, event.data.host ?? null);
    });
    showSwitch();
    $("notify").onclick = async () => {
      say($("notifyout"), "");
      try {
        if (notifying) {
          await unsubscribe();
        } else {
          await subscribe(true);
          localStorage.setItem(NOTIFY_KEY, "on");
        }
      } catch (e) { say($("notifyout"), e.message); }
      showSwitch();
    };
    if (localStorage.getItem(NOTIFY_KEY) === "on") {
      subscribe(false).then(showSwitch, (e) => say($("notifyout"), e.message));
    }
  }
  function onMessage(m) {
    if (m.id !== undefined && !m.method && pending.has(m.id)) {
      const w = pending.get(m.id); pending.delete(m.id);
      m.error ? w.reject(new Error(m.error.message || "refused")) : w.resolve(m.result);
    } else if (m.method === "serverRequest/resolved") {
      const t = threadOf(m), cards = approvals.get(t);
      if (cards && cards.delete(m.params.requestId)) {
        if (!cards.size) approvals.delete(t);
        if (thread === t) renderApprovals();
      }
    } else if ((APPROVALS.includes(m.method) || ELSEWHERE.includes(m.method)) && m.id !== undefined) {
      const elsewhere = ELSEWHERE.includes(m.method), t = threadOf(m);
      if (!t || typeof t !== "string" || t.length > 256) return;
      if (!approvals.has(t)) {
        if (approvals.size >= MAX_THREADS) return stopOnOverflow();
        approvals.set(t, new Map());
      }
      const cards = approvals.get(t);
      if (cards.has(m.id)) return;
      if (typeof m.id !== "string" && !Number.isSafeInteger(m.id)) return;
      if (String(m.id).length > 256 || (!elsewhere && JSON.stringify(m).length > 8192)) return stopOnOverflow();
      let count = 0;
      for (const group of approvals.values()) count += group.size;
      if (count >= MAX_PENDING) return stopOnOverflow();
      // Of a question answered elsewhere only the thread is kept: its form can be large and is never drawn.
      cards.set(m.id, elsewhere ? { message: { id: m.id, method: m.method, params: { threadId: t } }, elsewhere }
        : { message: m, sending: false, note: "" });
      notify("approval", t);
      if (t === thread) renderApprovals();
      else say($("route"), (elsewhere ? "A question" : "An approval") + " is waiting in another session.");
    } else if (m.method === "turn/completed" && m.params) {
      if (m.params.turn?.status !== "interrupted") notify("turn", threadOf(m));
    } else if (m.method === "item/agentMessage/delta" && m.params) {
      const t = threadOf(m);
      if (!t || typeof t !== "string" || t.length > 256) return;
      if (!logs.has(t) && logs.size >= MAX_THREADS) return stopOnOverflow();
      // A long session keeps the end of its log, never half a character at the cut.
      const log = (logs.get(t) || "") + (m.params.delta || "");
      logs.set(t, log.length > MAX_LOG ? log.slice(-MAX_LOG).replace(/^[\uDC00-\uDFFF]/, "") : log);
      if (t === thread) $("log").textContent = logs.get(t);
    }
  }
  function stopOnOverflow() {
    stopped = "Session limit reached. Reload to reconnect.";
    if (ws) ws.close();
    say($("route"), stopped);
  }
  function connect() {
    return new Promise((resolve, reject) => {
      const scheme = location.protocol === "https:" ? "wss:" : "ws:";
      const url = scheme + "//" + location.host + "/ws";
      ws = csrf === null ? new WebSocket(url) : new WebSocket(url, ["ragon-csrf." + csrf]);
      ws.onerror = () => reject(new Error("no connection"));
      ws.onclose = () => {
        ws = connection = null;
        stopped ||= "Disconnected: pending approvals are still waiting; reload to answer them.";
        reject(new Error("disconnected"));
        for (const [, w] of waiting) w.reject(new Error("disconnected"));
        waiting.clear();
        for (const w of pending.values()) w.reject(new Error("disconnected"));
        pending.clear();
        say($("route"), stopped);
      };
      ws.onmessage = (event) => {
        if (stopped) return;
        if (typeof event.data !== "string" || event.data.length > MAX_FRAME) return stopOnOverflow();
        let f; try { f = JSON.parse(event.data); } catch (_) { return; }
        if (f.answer !== undefined && waiting.has(f.answer)) {
          const w = waiting.get(f.answer); waiting.delete(f.answer);
          f.error ? w.reject(new Error(f.error)) : w.resolve(f.result);
        } else if (f.event && f.event.channel === "work://message") {
          onMessage(f.event.payload || {});
        } else if (f.event && f.event.channel === "work://exit" && host !== null) {
          stopped = "The linked computer is not connected any more. Reload to try again.";
          ws.close();
        }
      };
      ws.onopen = async () => {
        try {
          await call(host === null ? { type: "work/start" } : { type: "work/start", host });
          await send("initialize", { clientInfo: { name: "ragon-phone", title: "Ragon phone page", version: "1" } });
          await call({ type: "work/send", message: { method: "initialized" } });
          resolve();
        } catch (e) { reject(e); }
      };
    });
  }
  async function ready() {
    if (stopped) throw new Error(stopped);
    if (!connection) connection = connect();
    await connection;
  }

  function renderApprovals() {
    $("approvals").textContent = "";
    for (const entry of (approvals.get(thread) || new Map()).values()) showApproval(entry);
  }

  function showApproval(entry) {
    const message = entry.message, t = threadOf(message);
    const box = document.createElement("div"); box.className = "card";
    const what = document.createElement("div");
    if (entry.elsewhere) {
      say(what, "This session waits for an answer that this page cannot give. Answer it in the Ragon app or the terminal.");
      box.append(what); $("approvals").append(box);
      return;
    }
    const p = message.params || {};
    say(what, p.command || p.reason || message.method);
    const yes = document.createElement("button"); say(yes, "Approve");
    const no = document.createElement("button"); say(no, "Decline"); no.className = "no";
    const note = document.createElement("div"); note.className = "note";
    // The card stays until the node confirmed the answer; a refusal or a dropped connection is shown on it.
    yes.disabled = no.disabled = entry.sending;
    say(note, entry.note);
    const answer = async (decision) => {
      if (thread !== t || approvals.get(t)?.get(message.id) !== entry || entry.sending) return;
      entry.sending = true; entry.note = "Sending...";
      renderApprovals();
      try {
        if (!ws) throw new Error("disconnected");
        await call({ type: "work/send", message: { id: message.id, result: { decision } } });
        const cards = approvals.get(t);
        if (cards?.get(message.id) === entry) {
          cards.delete(message.id);
          if (!cards.size) approvals.delete(t);
        }
      } catch (e) {
        entry.sending = false;
        entry.note = "Not sent: " + (e.message || "refused") + ". The approval is still waiting.";
      }
      if (thread === t) renderApprovals();
    };
    yes.onclick = () => answer("accept"); no.onclick = () => answer("decline");
    box.append(what, yes, no, note); $("approvals").append(box);
  }

  async function sessions() {
    await ready();
    const out = await send("thread/list", { limit: 30 });
    const list = $("sessions"); list.textContent = "";
    if (!Array.isArray(out.data) || out.data.length > 30) return stopOnOverflow();
    for (const t of out.data) {
      const b = document.createElement("button");
      say(b, (t.preview || t.id || "session").slice(0, 80));
      names.set(t.id, b.textContent);
      b.onclick = () => attach(t.id, b.textContent);
      list.append(b);
    }
  }
  async function attach(id, name) {
    await ready();
    await send("thread/resume", { threadId: id });
    thread = id; $("open").hidden = false; say($("title"), name);
    say($("log"), logs.get(id) || ""); renderApprovals();
  }
  async function speak() {
    const text = $("say").value.trim();
    if (!thread || !text) return;
    await send("turn/start", { threadId: thread, input: [{ type: "text", text }] });
    $("say").value = "";
  }
  async function jsonBody(response) {
    const reader = response.body.getReader(), bytes = new Uint8Array(MAX_FRAME);
    let size = 0;
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value.byteLength > MAX_FRAME - size) {
          await reader.cancel();
          throw new Error("Response too large");
        }
        bytes.set(value, size);
        size += value.byteLength;
      }
    } finally { reader.releaseLock(); }
    return JSON.parse(new TextDecoder().decode(bytes.subarray(0, size)));
  }

  // A body that is not JSON is `empty`; one that is too large is an error, never read on.
  async function jsonOr(response, empty) {
    try { return await jsonBody(response); } catch (e) { if (e instanceof SyntaxError) return empty; throw e; }
  }

  async function task() {
    const body = { environment_id: $("env").value.trim(), branch: $("branch").value.trim() || "main", prompt: $("prompt").value };
    const r = await fetch("/api/phone/cloud-task", { method: "POST", headers: signed({ "content-type": "application/json" }), body: JSON.stringify(body) });
    const j = await jsonOr(r, {});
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
    const j = await jsonOr(r, null);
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
      const given = await fetch("/auth/csrf", { cache: "no-store" });
      const value = given.ok ? (await jsonOr(given, null))?.csrf : null;
      if (typeof value === "string" && value) csrf = value;
    }
    $("refresh").onclick = () => sessions().catch((e) => say($("route"), e.message));
    $("send").onclick = () => speak().catch((e) => say($("route"), e.message));
    $("task").onclick = () => task().catch((e) => say($("taskout"), e.message));
    // A tap after the page was closed opens it with the computer and the thread in the address.
    const tapped = j.notifications === true ? address() : null;
    if (tapped && tapped.host !== null) {
      if (localStorage.getItem(NOTIFY_KEY) === "on" && await mayOpen(tapped.host)) {
        host = tapped.host;
        say($("route"), "Connected by " + j.route + ", on a linked computer");
        $("back").hidden = false;
        $("back").onclick = () => { location.hash = ""; location.reload(); };
      } else {
        location.hash = "";
        say($("route"), "That session cannot be opened from this device now.");
      }
    }
    sessions().catch((e) => say($("route"), e.message));
    if (j.notifications === true) {
      notifications();
      if (tapped && tapped.host === host) open(tapped.thread, host);
    }
  }
  start().catch((e) => say($("route"), e.message));
})();
