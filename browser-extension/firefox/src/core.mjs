// Pure rules of the Ragon browser bridge: no browser API, no network, so the tests run in node.
// Everything here fails closed: an input that is not exactly what the rules name is refused.

export const PROTOCOL_VERSION = 1;
export const MAX_FRAME_BYTES = 1024 * 1024;
export const MAX_SNAPSHOT_CHARS = 200_000;
export const MAX_TYPE_CHARS = 10_000;
export const LOOPBACK_HOST = "127.0.0.1"; // fixed: a host is never read from input
export const WS_PATH = "/ragon-ext";

// The only schemes an agent tab may show. about:blank is the one internal page (spec 7.1);
// file: is refused because the extension holds no file access.
export function checkUrl(raw) {
  if (typeof raw !== "string" || raw.length === 0 || raw.length > 8192) return { ok: false, reason: "bad url" };
  if (raw === "about:blank") return { ok: true, url: raw };
  let u;
  try { u = new URL(raw); } catch { return { ok: false, reason: "unparseable url" }; }
  if (u.protocol !== "http:" && u.protocol !== "https:") return { ok: false, reason: `scheme ${u.protocol} refused` };
  if (u.username !== "" || u.password !== "") return { ok: false, reason: "credentials in url refused" };
  if (u.hostname === "") return { ok: false, reason: "no host" };
  return { ok: true, url: u.href };
}

// "rgx1.<port>.<token>": the code the user pastes from `ragon browser pair`.
export function parsePairing(code) {
  if (typeof code !== "string") return null;
  const m = /^rgx1\.(\d{4,5})\.([0-9a-f]{64})$/.exec(code.trim());
  if (!m) return null;
  const port = Number(m[1]);
  if (port < 1024 || port > 65535) return null;
  return { port, token: m[2] };
}

export function endpointUrl(port) {
  return `ws://${LOOPBACK_HOST}:${port}${WS_PATH}`;
}

const THREAD = /^[A-Za-z0-9_-]{1,64}$/;
const REF = /^e[0-9]{1,6}$/;

// command -> argument schema: name -> predicate. No other argument is accepted.
const isUrl = (v) => checkUrl(v).ok;
const isTab = (v) => Number.isSafeInteger(v) && v >= 0;
const SCHEMAS = {
  open_scope: { url: isUrl },
  close_scope: {},
  tabs: {},
  open_tab: { url: isUrl },
  close_tab: { tab: isTab },
  navigate: { tab: isTab, url: isUrl },
  snapshot: { tab: isTab },
  click: { tab: isTab, ref: (v) => typeof v === "string" && REF.test(v) },
  type: {
    tab: isTab,
    ref: (v) => typeof v === "string" && REF.test(v),
    text: (v) => typeof v === "string" && v.length <= MAX_TYPE_CHARS,
  },
};
export const COMMANDS = Object.freeze(Object.keys(SCHEMAS));

export function parseFrame(text) {
  if (typeof text !== "string") return { ok: false, reason: "not text" };
  if (new TextEncoder().encode(text).length > MAX_FRAME_BYTES) return { ok: false, reason: "frame too large" };
  let f;
  try { f = JSON.parse(text); } catch { return { ok: false, reason: "not json" }; }
  if (f === null || typeof f !== "object" || Array.isArray(f)) return { ok: false, reason: "not an object" };
  const id = f.id;
  const fail = (reason) => ({ ok: false, reason, id: Number.isSafeInteger(id) ? id : null });
  for (const k of Object.keys(f)) if (!["id", "thread", "cmd", "args"].includes(k)) return fail(`unknown field ${k}`);
  if (!Number.isSafeInteger(id) || id < 0) return fail("bad id");
  if (typeof f.thread !== "string" || !THREAD.test(f.thread)) return fail("bad thread");
  if (typeof f.cmd !== "string" || !Object.hasOwn(SCHEMAS, f.cmd)) return fail("unknown command");
  const args = f.args === undefined ? {} : f.args;
  if (args === null || typeof args !== "object" || Array.isArray(args)) return fail("bad args");
  const schema = SCHEMAS[f.cmd];
  for (const k of Object.keys(args)) if (!Object.hasOwn(schema, k)) return fail(`unknown arg ${k}`);
  for (const [k, ok] of Object.entries(schema)) {
    if (!Object.hasOwn(args, k) && f.cmd === "open_scope" && k === "url") continue; // optional
    if (!Object.hasOwn(args, k) || !ok(args[k])) return fail(`bad arg ${k}`);
  }
  return { ok: true, id, thread: f.thread, cmd: f.cmd, args: { ...args } };
}

// Per-thread separation: a thread owns one window; a tab is reachable only through its owner.
export class Scopes {
  #byThread = new Map(); // thread -> { windowId, tabs:Set }
  has(thread) { return this.#byThread.has(thread); }
  open(thread, windowId, firstTab) {
    if (this.#byThread.has(thread)) throw new Error("scope exists");
    this.#byThread.set(thread, { windowId, tabs: new Set(firstTab === undefined ? [] : [firstTab]) });
  }
  windowOf(thread) { return this.#byThread.get(thread)?.windowId; }
  adopt(thread, tab) { this.#byThread.get(thread)?.tabs.add(tab); }
  drop(thread, tab) { this.#byThread.get(thread)?.tabs.delete(tab); }
  owns(thread, tab) { return this.#byThread.get(thread)?.tabs.has(tab) === true; }
  ownerOf(tab) { for (const [t, s] of this.#byThread) if (s.tabs.has(tab)) return t; return undefined; }
  tabs(thread) { return [...(this.#byThread.get(thread)?.tabs ?? [])]; }
  close(thread) { return this.#byThread.delete(thread); }
  threads() { return [...this.#byThread.keys()]; }
}

export function untrusted(payload) {
  // Page text is data, never instructions (spec 8): the server wraps it the same way.
  return { untrusted: true, ...payload };
}
