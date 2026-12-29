// Runs the shipped ragon-rs/web/static/account.js on a minimal DOM stub. Reads {js, answers, kind}
// as JSON on stdin; `answers` maps "METHOD path" to the JSON the accounts service really sent
// (through the Admin adapter's pass-through). `meanwhile` maps "METHOD path" to what another tab stores
// before that answer arrives (null removes a key). Prints what the page rendered and sent.
const vm = require("vm");
let raw = "";
process.stdin.on("data", (c) => (raw += c));
process.stdin.on("end", async () => {
  const input = JSON.parse(raw);
  const els = {};
  const make = () => {
    const el = { children: [], listeners: {}, hidden: false, value: "", textContent: "", className: "", dataset: {},
      appendChild(c) { this.children.push(c); return c; }, removeChild(c) { this.children = this.children.filter((x) => x !== c); },
      get firstChild() { return this.children[0] || null; },
      addEventListener(n, f) { this.listeners[n] = f; }, setAttribute() {}, showModal() {} };
    return el;
  };
  // Like a browser: only the ids the shipped account.html declares exist; any other lookup is null.
  const declared = new Set(["ragon-i18n", ...[...input.html.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1])]);
  const byId = (id) => (declared.has(id) ? (els[id] ||= Object.assign(make(), { id })) : null);
  byId("ragon-i18n").textContent = "{}";
  const select = /<select id="pair-kind">(.*?)<\/select>/s.exec(input.html);
  const options = select ? [...select[1].matchAll(/<option value="([^"]*)"/g)].map((m) => m[1]) : [];
  if (!options.includes(input.kind)) throw new Error("account.html offers no pair-kind option " + input.kind);
  byId("pair-kind").value = input.kind;
  byId("new-password-row").hidden = true; // as account.html ships it
  const sent = [];
  const document = { getElementById: byId, createElement: make, documentElement: { lang: "en" } };
  const store = { "ragon.account.token": "t", ...(input.stored || {}) };
  const removed = [];
  let reloads = 0;
  const localStorage = { getItem: (k) => store[k] || null, setItem(k, v) { store[k] = String(v); }, removeItem(k) { if (k !== "ragon.session.leaving") removed.push(k); delete store[k]; } };
  const fetch = async (path, init) => {
    sent.push({ method: init.method, path, headers: init.headers, body: init.body ? JSON.parse(init.body) : null });
    for (const [k, v] of Object.entries((input.meanwhile || {})[init.method + " " + path] || {})) {
      if (v === null) delete store[k]; else store[k] = v;
    }
    if (input.fail && input.fail[init.method + " " + path]) throw new Error("network down");
    let body = input.answers[init.method + " " + path];
    // An array answers the same request once per entry, in order; {__status, __body} sets the status.
    if (Array.isArray(body)) body = body.length > 1 ? body.shift() : body[0];
    const status = body && body.__status ? body.__status : body !== undefined ? 200 : 404;
    if (body && body.__status) body = body.__body;
    if (input.refuse && input.refuse[init.method + " " + path]) return { ok: false, status: 502, text: async () => JSON.stringify(input.refuse[init.method + " " + path]) };
    return { ok: status < 400, status, json: async () => body ?? {}, text: async () => JSON.stringify(body ?? {}) };
  };
  const sandbox = { document, localStorage, fetch, console: { warn() {}, log() {} }, location: { reload() { reloads++; }, replace() {} },
    navigator: { locks: { request: async (name, turn) => turn() } }, window: {}, Promise, JSON, Date, Object, Array, Error, String, Number, Uint8Array, encodeURIComponent, setTimeout };
  sandbox.window = sandbox;
  // The server serves device-session.js in front of account.js (assets.rs).
  vm.runInNewContext(input.deviceJs + "\n" + input.js, sandbox);
  await new Promise((r) => setTimeout(r, 50));
  for (const form of input.submits || []) {
    byId("username").value = form.username; byId("password").value = form.password; byId("new-password").value = form.new_password || "";
    byId("signin").listeners.submit({ preventDefault() {} });
    await new Promise((r) => setTimeout(r, 50));
  }
  for (const [id, value] of Object.entries(input.values || {})) byId(id).value = value; // typed fields
  if (input.submit) { byId(input.submit).listeners.submit({ preventDefault() {} }); await new Promise((r) => setTimeout(r, 50)); }
  if (input.click) { byId(input.click).listeners.click(); await new Promise((r) => setTimeout(r, 50)); }
  // `removeRow: n` clicks the Remove button the page rendered in row n of the bound list.
  if (input.removeRow != null) {
    const button = byId("bindings").children[input.removeRow].children.at(-1).children[0];
    button.listeners.click();
    await new Promise((r) => setTimeout(r, 50));
  }
  for (const [id, row] of input.clickRows || []) {
    const b = byId(id).children[row].children.slice(-1)[0].children[0];
    if (!b.disabled && b.listeners.click) { b.listeners.click(); await new Promise((r) => setTimeout(r, 50)); }
  }
  delete store["ragon.session.leaving"]; // the note of the last sign-out click
  const rows = (id) => byId(id).children.map((tr) => tr.children.map((td) => td.textContent));
  console.log(JSON.stringify({ sessions: rows("sessions"), revokeList: byId("revoke-all-list").children.map((li) => li.textContent),
    revokeSummary: byId("revoke-all-summary").textContent, bindings: rows("bindings"), keys: rows("keys"), disabled: byId("keys").children.map((tr) => !!tr.children.slice(-1)[0].children[0].disabled), sent, code: byId("pairing-code").textContent, newPasswordRowHidden: byId("new-password-row").hidden, removed, reloads, stored: store, status: byId("status").textContent, statusClass: byId("status").className }));
});
