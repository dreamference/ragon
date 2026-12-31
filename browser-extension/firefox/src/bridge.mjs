// The bridge: one authenticated loopback WebSocket to the local `ragon`, and the agent's own
// windows. The server decides what is allowed and asks the user; this side only executes a
// validated command inside a window it created itself, and refuses everything else.
import {
  MAX_FRAME_BYTES, PROTOCOL_VERSION, checkUrl, endpointUrl, parseFrame, parsePairing, Scopes, untrusted,
} from "./core.mjs";

const MAX_PENDING = 8;
const MAX_SCOPES = 64;
const MAX_TABS = 3;
const enc = new TextEncoder();
const hex = (buf) => [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");

export async function hmacHex(subtle, keyHex, message) {
  const key = await subtle.importKey("raw", enc.encode(keyHex), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return hex(await subtle.sign("HMAC", key, enc.encode(message)));
}

function sameHex(a, b) { // constant time over equal-length strings
  if (typeof a !== "string" || typeof b !== "string" || a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return d === 0;
}

export class Bridge {
  #lastRef = 0; // highest element ref any snapshot returned; never reset
  #api; #WebSocket; #subtle; #random; #ws = null; #state = "idle"; #key = null; #cnonce = null; #snonce = null;
  #scopes = new Scopes(); #popupBudget = new Map();
  constructor({ api, WebSocketImpl, subtle, randomHex, onState = () => {} }) {
    this.#api = api; this.#WebSocket = WebSocketImpl; this.#subtle = subtle; this.#random = randomHex; this.onState = onState;
    api.tabs.onCreated.addListener((tab) => this.#onCreated(tab));
    api.tabs.onUpdated.addListener((id, change, tab) => this.#onUpdated(id, change, tab));
    api.tabs.onDetached.addListener((id) => this.#onRemoved(id));
    api.tabs.onRemoved.addListener((id) => this.#onRemoved(id));
    api.windows.onRemoved.addListener((wid) => this.#onWindowRemoved(wid));
  }
  get state() { return this.#state; }
  get scopes() { return this.#scopes; }

  #set(state) { this.#state = state; this.onState(state); }

  connect(pairingCode) {
    const p = parsePairing(pairingCode);
    if (!p) {
      if (!this.#ws) this.#set("refused: bad pairing code");
      return false;
    }
    this.disconnect();
    this.#key = p.token;
    this.#set("connecting");
    const ws = new this.#WebSocket(endpointUrl(p.port));
    this.#ws = ws;
    let queue = Promise.resolve();
    let pending = 0;
    ws.onmessage = ({ data }) => {
      if (this.#ws !== ws) return;
      if (typeof data !== "string" || data.length > MAX_FRAME_BYTES ||
          enc.encode(data).length > MAX_FRAME_BYTES || pending >= MAX_PENDING) {
        this.#fail(ws, "inbound frame or queue limit");
        return;
      }
      pending++;
      queue = queue.then(() => this.#onMessage(ws, data))
        .catch(() => this.#fail(ws, "internal error"))
        .finally(() => { pending--; });
    };
    ws.onclose = () => { if (this.#ws === ws) this.#teardown("closed"); };
    ws.onerror = () => { if (this.#ws === ws) this.#teardown("error"); };
    return true;
  }

  disconnect() {
    const ws = this.#ws;
    this.#teardown("idle");
    try { ws?.close(); } catch { /* already closed */ }
  }

  // Fail closed: any protocol breach drops the link and closes every agent window it opened.
  #fail(ws, reason) {
    if (this.#ws !== ws) return;
    try { ws.close(); } catch { /* ignore */ }
    this.#teardown(`failed: ${reason}`);
  }

  #teardown(state) {
    this.#ws = null; this.#key = null; this.#cnonce = null; this.#snonce = null;
    const threads = this.#scopes.threads();
    for (const t of threads) {
      const wid = this.#scopes.windowOf(t);
      this.#scopes.close(t);
      if (wid !== undefined) Promise.resolve(this.#api.windows.remove(wid)).catch(() => {});
    }
    this.#popupBudget.clear();
    this.#set(state);
  }

  #send(ws, obj) { ws.send(JSON.stringify(obj)); }

  async #onMessage(ws, data) {
    if (this.#ws !== ws) return;
    if (typeof data !== "string") return this.#fail(ws, "binary frame");
    if (this.#state === "connecting") {
      let m; try { m = JSON.parse(data); } catch { return this.#fail(ws, "not json"); }
      if (m?.type !== "challenge" || typeof m.nonce !== "string" || !/^[0-9a-f]{32}$/.test(m.nonce) || m.v !== PROTOCOL_VERSION)
        return this.#fail(ws, "bad challenge");
      this.#snonce = m.nonce; this.#cnonce = this.#random(16);
      const mac = await hmacHex(this.#subtle, this.#key, `ext|${this.#snonce}|${this.#cnonce}`);
      if (this.#ws !== ws) return;
      this.#send(ws, { type: "hello", v: PROTOCOL_VERSION, cnonce: this.#cnonce, mac });
      this.#set("authenticating");
      return;
    }
    if (this.#state === "authenticating") {
      let m; try { m = JSON.parse(data); } catch { return this.#fail(ws, "not json"); }
      const want = await hmacHex(this.#subtle, this.#key, `srv|${this.#snonce}|${this.#cnonce}`);
      if (this.#ws !== ws) return;
      if (m?.type !== "welcome" || !sameHex(m.mac, want)) return this.#fail(ws, "server not authenticated");
      this.#key = null; // the secret is not needed again on this link
      this.#set("connected");
      return;
    }
    if (this.#state !== "connected") return this.#fail(ws, "frame in state " + this.#state);
    const f = parseFrame(data);
    if (!f.ok) {
      if (f.id !== null && f.id !== undefined) this.#send(ws, { id: f.id, ok: false, error: f.reason });
      else this.#fail(ws, f.reason);
      return;
    }
    let reply;
    try { reply = { id: f.id, ok: true, result: await this.#run(ws, f) }; }
    catch (e) { reply = { id: f.id, ok: false, error: String(e?.message ?? e).slice(0, 300) }; }
    if (this.#ws !== ws) return;
    const frame = JSON.stringify(reply);
    if (frame.length > MAX_FRAME_BYTES || enc.encode(frame).length > MAX_FRAME_BYTES) {
      this.#send(ws, { id: f.id, ok: false, error: "response exceeds frame limit" });
      return;
    }
    ws.send(frame);
  }

  async #tabOf(ws, thread, tab) {
    if (!this.#scopes.owns(thread, tab)) throw new Error("tab is not in this thread's window");
    const current = await this.#api.tabs.get(tab);
    if (this.#ws !== ws || !this.#scopes.owns(thread, tab)) throw new Error("tab ownership ended");
    if (current.windowId !== this.#scopes.windowOf(thread)) {
      this.#scopes.drop(thread, tab);
      throw new Error("tab left this thread's window");
    }
    return current;
  }

  async #run(ws, { thread, cmd, args }) {
    const api = this.#api;
    if (cmd === "open_scope") {
      if (this.#scopes.has(thread)) throw new Error("scope exists");
      if (this.#scopes.threads().length >= MAX_SCOPES) throw new Error("window limit reached");
      const url = args.url ?? "about:blank";
      const w = await api.windows.create({ url, focused: false, type: "normal" });
      if (this.#ws !== ws) {
        await api.windows.remove(w.id);
        throw new Error("connection ended");
      }
      this.#scopes.open(thread, w.id, w.tabs?.[0]?.id);
      return { window: w.id, tabs: this.#scopes.tabs(thread) };
    }
    if (!this.#scopes.has(thread)) throw new Error("no scope for thread");
    this.#popupBudget.set(thread, 1); // one adopted pop-up per command (spec 7.1)
    if (cmd === "close_scope") {
      const wid = this.#scopes.windowOf(thread);
      this.#popupBudget.delete(thread);
      this.#scopes.close(thread);
      await api.windows.remove(wid);
      return {};
    }
    if (cmd === "tabs") {
      const out = [];
      for (const id of this.#scopes.tabs(thread)) {
        const t = await this.#tabOf(ws, thread, id);
        out.push({ id, url: t.url ?? "", title: t.title ?? "" });
      }
      return untrusted({ tabs: out });
    }
    if (cmd === "open_tab") {
      if (this.#scopes.tabs(thread).length >= MAX_TABS) throw new Error("tab limit reached");
      const windowId = this.#scopes.windowOf(thread);
      const t = await api.tabs.create({ windowId, url: args.url, active: false });
      if (this.#ws !== ws || this.#scopes.windowOf(thread) !== windowId || t.windowId !== windowId)
        throw new Error("window ownership ended");
      this.#scopes.adopt(thread, t.id);
      return { tab: t.id };
    }
    const t = await this.#tabOf(ws, thread, args.tab);
    if (cmd === "close_tab") { this.#scopes.drop(thread, args.tab); await api.tabs.remove(args.tab); return {}; }
    if (cmd === "navigate") { await api.tabs.update(args.tab, { url: args.url }); return {}; }
    // snapshot, click, type: the content script, injected on demand into this agent tab only.
    if (!checkUrl(t.url).ok) throw new Error("tab shows a page the agent may not use");
    await api.scripting.executeScript({ target: { tabId: args.tab }, files: ["src/content.js"] });
    const live = await this.#tabOf(ws, thread, args.tab);
    if (live.url !== t.url) throw new Error("tab navigated");
    const r = await api.tabs.sendMessage(args.tab,
      { ragon: cmd, ref: args.ref, text: args.text, ...(cmd === "snapshot" ? { after: this.#lastRef } : {}) });
    if (cmd !== "snapshot") return r;
    // Each document counts on its own, so the highest ref handed out is kept here.
    for (const e of r?.elements ?? []) this.#lastRef = Math.max(this.#lastRef, Number(String(e.ref).slice(1)) || 0);
    return untrusted(r);
  }

  // A tab opened by an agent tab: adopt one per command, close the rest, tell the server.
  async #onCreated(tab) {
    if (this.#state !== "connected") return;
    const owner = tab.openerTabId === undefined ? undefined : this.#scopes.ownerOf(tab.openerTabId);
    if (owner === undefined || tab.windowId !== this.#scopes.windowOf(owner)) return;
    const ws = this.#ws;
    try {
      await this.#tabOf(ws, owner, tab.openerTabId);
      const current = await this.#api.tabs.get(tab.id);
      if (ws !== this.#ws || !this.#scopes.owns(owner, tab.openerTabId) ||
          current.windowId !== this.#scopes.windowOf(owner)) return;
    } catch { return; }
    const budget = this.#popupBudget.get(owner) ?? 0;
    if (budget > 0 && this.#scopes.tabs(owner).length < MAX_TABS) { this.#popupBudget.set(owner, budget - 1); this.#scopes.adopt(owner, tab.id); this.#event({ event: "popup_adopted", thread: owner, tab: tab.id }); }
    else { Promise.resolve(this.#api.tabs.remove(tab.id)).catch(() => {}); this.#event({ event: "popup_closed", thread: owner }); }
  }

  #onUpdated(id, change, tab) {
    if (this.#state !== "connected" || change.url === undefined) return;
    const owner = this.#scopes.ownerOf(id);
    if (owner === undefined) return;
    if (tab.windowId !== this.#scopes.windowOf(owner)) { this.#scopes.drop(owner, id); return; }
    if (checkUrl(change.url).ok) return;
    // an agent tab reached a page it may not show (redirect, internal page): blank it, report.
    Promise.resolve(this.#api.tabs.update(id, { url: "about:blank" })).catch(() => {});
    this.#event({ event: "navigation_refused", thread: owner, tab: id });
  }

  #onRemoved(id) { const o = this.#scopes.ownerOf(id); if (o !== undefined) this.#scopes.drop(o, id); }
  #onWindowRemoved(wid) {
    for (const t of this.#scopes.threads()) if (this.#scopes.windowOf(t) === wid) {
      this.#popupBudget.delete(t);
      this.#scopes.close(t); this.#event({ event: "window_closed", thread: t });
    }
  }
  #event(obj) { try { if (this.#ws && this.#state === "connected") this.#send(this.#ws, { type: "event", ...obj }); } catch { /* link gone */ } }
}
