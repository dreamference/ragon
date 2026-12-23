// Runs the shipped ragon-rs/web/static/login.js on a DOM stub against a fake accounts server that
// rotates its refresh tokens like the real one, or answers each refresh with the error status
// `refreshStatus`, and each hand-over at `/session` with the status `sessionStatus`. `meanwhile` is
// what another tab does to the stored session during the call to `during` ("/refresh" unless named):
// null removes it, a session replaces it. Reads {js, reloads, appSession, refreshStatus,
// sessionStatus, during, meanwhile} as JSON on stdin; the browser's localStorage survives the reloads. Prints the stored session and every call the page made.
// With `deviceJs` (the shipped device-session.js) the browser already has an account and the page is
// `/signin?reauth=1`: the password form is sent, and the answer is a device's own grant (at9, rt9).
const vm = require("vm");
let raw = "";
process.stdin.on("data", (c) => (raw += c));
process.stdin.on("end", async () => {
  const input = JSON.parse(raw);
  const store = { "ragon.session": JSON.stringify({ access_token: "at1", refresh_token: "rt1", at: 0 }) };
  const localStorage = { getItem: (k) => (k in store ? store[k] : null), setItem: (k, v) => { store[k] = String(v); }, removeItem: (k) => { delete store[k]; } };
  if (input.deviceJs) Object.assign(store, { "ragon.account.token": "at1", "ragon.account.refresh": "rt1" });
  // Server side: the chain of refresh tokens of one session. A presented token that an earlier
  // rotation (the app-server's) replaced is answered with the session's newest tokens.
  let chain = ["rt1"];
  for (let i = 0; i < input.advancedByAppServer; i++) chain.push("rt" + (chain.length + 1));
  const sent = [];
  const fetch = async (path, init) => {
    const body = init.body ? JSON.parse(init.body) : {};
    sent.push({ method: init.method, path, refresh: body.refresh_token || null, bearer: (init.headers || {}).Authorization || null });
    let answer = null;
    if (path.endsWith(input.during || "/refresh") && input.meanwhile !== undefined) {
      if (input.meanwhile) store["ragon.session"] = JSON.stringify(input.meanwhile);
      else for (const name of ["ragon.session", "ragon.account.token", "ragon.account.refresh"]) delete store[name];
    }
    if (path.endsWith("/logins")) return { ok: true, status: 200, json: async () => ({ access_token: "at9", refresh_token: "rt9", expires_in: 600 }) };
    if (path.endsWith("/refresh") && input.refreshStatus) return { ok: false, status: input.refreshStatus, json: async () => ({}) };
    if (path.endsWith("/session") && input.sessionStatus) return { ok: false, status: input.sessionStatus, json: async () => ({}) };
    if (path.endsWith("/refresh")) {
      if (chain.includes(body.refresh_token)) {
        chain.push("rt" + (chain.length + 1));
        const n = chain.length;
        answer = { access_token: "at" + n, refresh_token: "rt" + n };
      }
    } else if (path.endsWith("/session")) {
      answer = {};
    }
    return { ok: answer !== null, status: answer !== null ? 200 : 401, json: async () => answer || {} };
  };
  const make = () => ({ children: [], listeners: {}, hidden: false, value: "", textContent: "", className: "", dataset: {}, style: {},
    classList: { add() {}, remove() {} }, appendChild(c) { return c; }, addEventListener(name, run) { this.listeners[name] = run; }, setAttribute() {}, focus() {}, removeAttribute() {} });
  for (let i = 0; i < input.reloads; i++) {
    const els = {};
    const document = { getElementById: (id) => (els[id] ||= make()), createElement: make, querySelector: () => make(),
      querySelectorAll: () => [], documentElement: { lang: "en", dataset: input.appSession ? { appSession: "1" } : {} } };
    els["ragon-i18n"] = Object.assign(make(), { textContent: "{}" });
    const location = { pathname: input.deviceJs ? "/signin" : "/login", search: input.deviceJs ? "?reauth=1" : "", href: "", assign() {}, replace() {} };
    const sandbox = { document, localStorage, fetch, location, history: { replaceState() {} }, console: { warn() {}, log() {} },
      window: {}, navigator: { language: "en" }, URLSearchParams, Promise, JSON, Date, Object, Array, Error, String, Number, setTimeout, encodeURIComponent };
    sandbox.window = sandbox;
    if (input.deviceJs) vm.runInNewContext(input.deviceJs, sandbox);
    vm.runInNewContext(input.js, sandbox);
    if (input.deviceJs) els["signin-form"].listeners.submit({ preventDefault() {} });
    await new Promise((r) => setTimeout(r, 50));
  }
  console.log(JSON.stringify({ stored: JSON.parse(store["ragon.session"] || "null"), account: store["ragon.account.token"] || null, sent }));
});
