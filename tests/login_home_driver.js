// Runs the shipped ragon-rs/web/static/login.js in a bare sandbox (no browser, no dependencies) as a
// secondary home would serve it, clicks "company sign-in" and prints the requests it made.
// Usage: node login_home_driver.js <path to login.js> <home|primary>
const fs = require("fs");
const path = require("path");
const vm = require("vm");
const [file, flavour] = process.argv.slice(2);
const els = {};
const el = (id) => (els[id] = els[id] || { id, hidden: false, textContent: "", className: "", href: "", dataset: {}, handlers: {}, previousSibling: null,
  addEventListener(n, f) { this.handlers[n] = f; }, focus() {}, setAttribute() {}, removeAttribute() {} });
el("ragon-i18n").textContent = "{}";
const calls = [];
const grants = [];
let polls = 0;
const reply = (status, body) => ({ ok: status < 400, status, json: async () => body });
const fetch = async (url, init) => {
  calls.push((init.method || "GET") + " " + url);
  if (url === "/api/admin/v1/access/logins" || url === "/auth/login") {
    grants.push(JSON.parse(init.body).served_page === true);
    return reply(400, { error: "password_change_required" });
  }
  if (url === "/auth/enterprise/mode") return reply(200, { enabled: true, home: flavour === "home" });
  if (url === "/auth/enterprise/home/start") return reply(200, { user_code: "ABCD-1234", verification_uri: "https://main.example/device", expires_in: 300 });
  if (url === "/auth/enterprise/home/session") return ++polls < 2 ? reply(400, { error: "authorization_pending" }) : reply(200, { access_token: "a", refresh_token: "r" });
  if (url === "/auth/enterprise/session") return reply(400, { error: "expired" }); // the primary-only handoff: a home never holds it
  if (url === "/auth/enterprise/start") return reply(200, { authorization_url: "https://idp.example/auth" });
  return reply(200, {});
};
const timers = [];
const store = {};
const storage = { getItem: (k) => (k in store ? store[k] : null), setItem: (k, v) => { store[k] = String(v); }, removeItem: (k) => { delete store[k]; } };
const sandbox = {
  document: { getElementById: (id) => el(id), documentElement: { dataset: {}, lang: "en" }, querySelector: () => null, title: "" },
  location: { pathname: "/signin", search: "", href: "", replace() {} }, history: { replaceState() {} },
  navigator: { languages: ["en"], language: "en", locks: { request: async (name, turn) => turn() } }, localStorage: storage, sessionStorage: storage, fetch, URLSearchParams, console,
  setTimeout: (f, ms) => { timers.push(f); return timers.length; }, clearTimeout: () => {}, Date, JSON, Promise, encodeURIComponent,
};
sandbox.window = sandbox;
const flush = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r)); };
(async () => {
  if (["node-empty", "served-empty", "remote-empty", "internet-empty"].includes(flavour)) {
    const internet = flavour === "internet-empty";
    sandbox.document.documentElement.dataset = {
      remotePassword: flavour === "remote-empty" ? "1" : undefined,
      browserSignin: flavour === "served-empty" ? "1" : undefined,
    };
    el("new-password-row").hidden = true;
    el("remote-empty-password").textContent = "Empty password guidance";
    const script = fs.readFileSync(file, "utf8");
    const device = fs.readFileSync(path.join(__dirname, "..", "ragon-rs", "web", "static", "device-session.js"), "utf8");
    vm.runInNewContext(internet ? script : device + "\n" + script, sandbox);
    await flush();
    for (const name of ["t-legacy", "t-unknown"]) {
      el("username").value = name;
      el("password").value = "";
      el(internet ? "signin" : "signin-form").handlers.submit({ preventDefault() {} });
      await flush();
    }
    console.log(JSON.stringify({ grants, prompted: !el("new-password-row").hidden, message: el(internet ? "status" : "message").textContent }));
    return;
  }
  // The server serves device-session.js in front of login.js (assets.rs).
  const device = fs.readFileSync(path.join(__dirname, "..", "ragon-rs", "web", "static", "device-session.js"), "utf8");
  vm.runInNewContext(device + "\n" + fs.readFileSync(file, "utf8"), sandbox);
  await flush();
  els["do-company"].handlers.click();
  await flush();
  const after = { code: el("home-code").textContent, boxHidden: el("home-box").hidden, open: el("home-open").href };
  for (let i = 0; i < 4 && timers.length; i++) { timers.shift()(); await flush(); }
  console.log(JSON.stringify({ calls, after, signedIn: !!store["ragon.session"], boxHiddenEnd: el("home-box").hidden }));
})().catch((e) => { console.error(String(e && e.stack || e)); process.exit(1); });
