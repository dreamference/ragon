// Runs the shipped ragon-rs/web/static/login.js on a DOM stub against a fake accounts server that
// rotates its refresh tokens like the real one, or answers each refresh with the error status
// `refreshStatus`, and each hand-over at `/session` with the status `sessionStatus`. `meanwhile` is
// what another tab does to the stored session during the call to `during` ("/refresh" unless named):
// null removes it, a session replaces it. Reads {js, reloads, appSession, refreshStatus,
// sessionStatus, during, meanwhile} as JSON on stdin; the browser's localStorage survives the reloads. Prints the stored session and every call the page made.
// `deviceJs` is the shipped device-session.js, which the server serves in front of login.js. With
// `account` the browser already has an account and the page is `/signin?reauth=1`: the password form is
// sent, and the answer is a device's own grant (at9, rt9). `beside` is what a second tab, a page of its
// own on the same storage and locks, does: "reload" (during the call to `during`: it renews the same
// sign-in), or, at the very moment the first tab writes the session for the `write`th time, "signOut" or
// "signIn"; with "leaves" it signs out during the call to `during`, before that call reaches the node.
// `locks` is how the browser queues tabs: "web" (navigator.locks) or "indexedDB", which fails its first
// `broken` openings. `seed` is what else the browser stored. `click` presses that button on a page that
// renews nothing; before the answer to its first DELETE another tab stores `replacedBy`. `offline`: the
// browser reaches nobody any more after the call to `during`. The node keeps the server's rule: a
// session that was signed out is refused, whatever its renewal (web_login.rs, tests/auth_login.rs);
// with `nodeForgets` it takes one, as it did before.
const vm = require("vm");
let raw = "";
process.stdin.on("data", (c) => (raw += c));
process.stdin.on("end", async () => {
  const input = JSON.parse(raw);
  const store = { "ragon.session": JSON.stringify({ access_token: "at1", refresh_token: "rt1", at: 0 }) };
  if (input.session) store["ragon.session"] = JSON.stringify(input.session);
  const localStorage = { getItem: (k) => (k in store ? store[k] : null), setItem: (k, v) => { store[k] = String(v); }, removeItem: (k) => { delete store[k]; } };
  Object.assign(store, input.seed || {});
  if (input.account) Object.assign(store, { "ragon.account.token": "at1", "ragon.account.refresh": "rt1" });
  // Server side: the chain of refresh tokens of one session. A presented token that an earlier
  // rotation (the app-server's) replaced is answered with the session's newest tokens.
  let chain = ["rt1"];
  for (let i = 0; i < input.advancedByAppServer; i++) chain.push("rt" + (chain.length + 1));
  const sent = [];
  const session = (bearer) => (/^at[1-8]$/.test(bearer) ? "at" : bearer);
  const ended = new Set();
  let broken = input.broken || 0, offline = false;
  let node = null; // the access token of the session the node holds
  // One queue for all tabs, as a browser's: `next` starts when the turn before it has ended.
  let queue = Promise.resolve();
  const inTurn = (run) => { const turn = queue.then(run); queue = turn.catch(() => {}); return turn; };
  const locks = { request: (name, run) => inTurn(run) };
  const indexedDB = { open() {
    if (broken === "throws") throw new Error("SecurityError");
    if (broken > 0) {
      broken--;
      const failing = { error: new Error("no database") };
      setTimeout(() => failing.onerror(), 0);
      return failing;
    }
    const open = { result: { createObjectStore() {}, close() {}, transaction() {
      const asked = {}, work = { objectStore: () => ({ get: () => asked }) };
      inTurn(() => { asked.onsuccess(); work.oncomplete(); });
      return work;
    } } };
    setTimeout(() => { open.onupgradeneeded(); open.onsuccess(); }, 0);
    return open;
  } };
  let second = null, writes = 0;
  // The first tab's own view of the storage: the second tab acts between its comparison and its write.
  const watched = (act) => (key, value) => {
    if (key === "ragon.session" && second && input.write && ++writes === input.write) {
      if (input.beside === "signOut") second.els["do-logout"].listeners.click();
      else second.sandbox.ragonDeviceSession.exclusive(() => second.sandbox.ragonDeviceSession.remember({ access_token: "b1", refresh_token: "s1", expires_in: 600 }));
    }
    act(key, value);
  };
  const fetch = async (path, init) => {
    const body = init.body ? JSON.parse(init.body) : {};
    sent.push({ method: init.method, path, refresh: body.refresh_token || null, bearer: (init.headers || {}).Authorization || null });
    let answer = null;
    if (offline) throw new Error("network down");
    if (init.method === "DELETE" && input.replacedBy) {
      for (const [name, value] of Object.entries(input.replacedBy)) { if (value === null) delete store[name]; else store[name] = value; }
      input.replacedBy = null;
    }
    if (path.endsWith(input.during || "/refresh") && input.beside === "leaves" && !second) {
      second = load(false, true);
      second.els["do-logout"].listeners.click();
      await new Promise((r) => setTimeout(r, 30));
      offline = Boolean(input.offline);
    }
    if (path.endsWith(input.during || "/refresh") && input.meanwhile !== undefined) {
      if (input.meanwhile) store["ragon.session"] = JSON.stringify(input.meanwhile);
      else for (const name of ["ragon.session", "ragon.account.token", "ragon.account.refresh"]) delete store[name];
    }
    if (path.endsWith(input.during || "/refresh") && input.beside === "reload" && !second) {
      second = load(false);
      await new Promise((r) => setTimeout(r, 30));
    }
    if (path.endsWith("/session") && init.method === "DELETE") {
      const bearer = init.headers.Authorization.replace("Bearer ", "");
      if (input.deleteStatus && !sent.some((c) => c.path.endsWith("/refresh"))) return { ok: false, status: input.deleteStatus, json: async () => ({}) };
      if (!input.nodeForgets) ended.add(session(bearer));
      if (node && session(node) === session(bearer)) node = null;
      return { ok: true, status: 200, json: async () => ({}) };
    }
    if (path.endsWith("/logins")) return { ok: true, status: 200, json: async () => ({ access_token: "at9", refresh_token: "rt9", expires_in: 600 }) };
    if (path.endsWith("/refresh") && input.refreshStatus) return { ok: false, status: input.refreshStatus, json: async () => ({}) };
    if (path.endsWith("/session") && input.sessionStatus) return { ok: false, status: input.sessionStatus, json: async () => ({}) };
    if (path.endsWith("/refresh")) {
      if (chain.includes(body.refresh_token)) {
        chain.push("rt" + (chain.length + 1));
        const n = chain.length;
        answer = { access_token: "at" + n, refresh_token: "rt" + n, expires_in: 600 };
      }
    } else if (path.endsWith("/session")) {
      const bearer = init.headers.Authorization.replace("Bearer ", "");
      if (ended.has(session(bearer))) return { ok: false, status: 409, json: async () => ({}) };
      answer = {};
      node = bearer;
    }
    return { ok: answer !== null, status: answer !== null ? 200 : 401, json: async () => answer || {} };
  };
  const make = () => ({ children: [], listeners: {}, hidden: false, value: "", textContent: "", className: "", dataset: {}, style: {},
    classList: { add() {}, remove() {} }, appendChild(c) { return c; }, addEventListener(name, run) { this.listeners[name] = run; }, setAttribute() {}, focus() {}, removeAttribute() {} });
  const load = (account, idle) => {
    const els = {};
    const document = { getElementById: (id) => (els[id] ||= make()), createElement: make, querySelector: () => make(),
      querySelectorAll: () => [], documentElement: { lang: "en", dataset: input.appSession ? { appSession: "1" } : {} } };
    els["ragon-i18n"] = Object.assign(make(), { textContent: "{}" });
    const location = { pathname: account || idle ? "/signin" : "/login", search: account || idle ? "?reauth=1" : "", href: "", assign() {}, replace() {} };
    const own = idle ? localStorage : { ...localStorage, setItem: watched(localStorage.setItem), removeItem: watched(localStorage.removeItem) };
    const sandbox = { document, localStorage: own, fetch, location, history: { replaceState() {} }, console: { warn() {}, log() {} },
      window: {}, indexedDB, navigator: input.locks === "indexedDB" ? { language: "en" } : { language: "en", locks }, URLSearchParams, Promise, JSON, Date, Object, Array, Error, String, Number, setTimeout, encodeURIComponent };
    sandbox.window = sandbox;
    vm.runInNewContext(input.deviceJs + "\n" + input.js, sandbox);
    if (account) els["signin-form"].listeners.submit({ preventDefault() {} });
    return { els, sandbox };
  };
  if (input.write) second = load(false, true);
  let page = null;
  if (input.click) {
    page = load(false, true);
    page.els[input.click].listeners.click();
    await new Promise((r) => setTimeout(r, 250));
  }
  for (let i = 0; i < input.reloads; i++) {
    page = load(input.account);
    await new Promise((r) => setTimeout(r, input.beside || input.broken ? 250 : 50));
  }
  console.log(JSON.stringify({ stored: JSON.parse(store["ragon.session"] || "null"), account: store["ragon.account.token"] || null, accountRefresh: store["ragon.account.refresh"] || null, message: page.els.message ? page.els.message.textContent : "", node, writes, sent }));
});
