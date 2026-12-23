// Two tabs of one browser run the shipped sign-in or Account page (device-session.js and login.js or
// account.js) on one storage and one cookie jar. The node and the accounts service act when a request
// arrives; its answer reaches the page, and its cookies the jar, only when a step delivers it. So a test
// chooses the order of the answers. Reads {deviceJs, js, page, stored, numbers, steps, fail, abandoned} as
// JSON on stdin. `numbers` are the sessions the service gives to the sign-ins in the order they arrive.
// `steps`: [tab, "submit"], [tab, "signOut"], ["answer", tab, what] with "logins" or "session", ["renew"]
// (another tab renews the stored sign-in), [tab, "replaces", then] (would a sign-in noted as `then` be
// stored). `fail` is the status, or "offline", of the first sign-outs, one each; "lost" is one the node
// carried out whose answer never came. `failDrop` is the same for the requests that name overtaken
// sign-ins. `abandoned` is a newer live sign-in that only the jar knows, `older` device cookies from
// before, `kept` more of the browser's storage. The rules are
// the node's own (ragon-rs/web/src/server.rs, tested by ragon-rs/web/tests/auth_login.rs).
const vm = require("vm");
let raw = "";
process.stdin.on("data", (c) => (raw += c));
process.stdin.on("end", async () => {
  const input = JSON.parse(raw);
  const settle = () => new Promise((r) => setTimeout(r, 15));
  const token = (n, step = 1) => `at${step}.${Buffer.from(JSON.stringify({ "https://ragon.dev/auth": { sid: n } })).toString("base64url")}.s`;
  const number = (bearer) => JSON.parse(Buffer.from(bearer.split(".")[1], "base64url"))["https://ragon.dev/auth"].sid;
  const store = { ...input.kept };
  const alive = new Set(), jar = new Set(); // sessions at the service; cookies in the browser
  let node = null; // the plain session the node holds
  const device = input.page === "device";
  if (input.stored) {
    const n = input.stored;
    alive.add(n);
    if (device) jar.add(n); else node = n;
    if (input.page === "account") Object.assign(store, { "ragon.account.token": token(n), "ragon.account.refresh": `rt${n}-1` });
    else store["ragon.session"] = JSON.stringify({ access_token: token(n), refresh_token: `rt${n}-1`, at: 1, id: n, device: device || undefined, expires: 9e15 });
    if (device) Object.assign(store, { "ragon.account.token": token(n), "ragon.account.refresh": `rt${n}-1` });
  }
  for (const n of input.older || []) { alive.add(n); jar.add(n); }
  if (input.abandoned) { alive.add(input.abandoned); jar.add(input.abandoned); }
  const numbers = [...(input.numbers || [])], fail = [...(input.fail || [])], failDrop = [...(input.failDrop || [])], waiting = [];
  const localStorage = { getItem: (k) => (k in store ? store[k] : null), setItem: (k, v) => { store[k] = String(v); }, removeItem: (k) => { delete store[k]; } };
  // What the node and the service do with a request, and the answer with the cookies it carries.
  const serve = (method, path, headers, body, cookies) => {
    const bearer = (headers.Authorization || "").replace("Bearer ", "") || null;
    const last = path.split("/").pop();
    const ok = (said, jarChange) => ({ status: 200, said, jarChange });
    if (last === "logins" || last === "token") {
      const n = numbers.shift();
      alive.add(n);
      return ok({ access_token: token(n), refresh_token: `rt${n}-1`, expires_in: 600 }, () => { if (body.remember_device) jar.add(n); });
    }
    if (method === "DELETE" && last === "session") {
      const only = headers["Admin-Overtaken-Sessions"]?.split(",").map(Number);
      const how = (only ? failDrop : fail).shift() || "ok";
      if (how === "offline") return { offline: true };
      if (how !== "ok" && how !== "lost") return { status: how, said: {} };
      const newer = bearer ? cookies.filter((n) => n > number(bearer)) : [];
      const known = !bearer || alive.has(number(bearer));
      const of = bearer ? number(bearer) : Infinity;
      const ending = cookies.filter((n) => (only ? only.includes(n) : n <= of));
      for (const n of ending) alive.delete(n);
      if (known && (only ? only.includes(node) : node !== null && node <= of)) node = null;
      if (how === "lost") return { offline: true };
      const gone = () => ending.forEach((n) => jar.delete(n));
      if (!only && !known && !ending.includes(of)) return { status: 401, said: { newer }, jarChange: gone };
      return ok({ newer }, gone);
    }
    if (last === "session") {
      const n = number(bearer);
      if (!cookies.length) node = n;
      return ok({});
    }
    if (last === "account:sign-out") { alive.delete(Number(/^rt(\d+)/.exec(body.token)[1])); return ok({}); }
    if (last === "refresh") {
      const n = Number(/^rt(\d+)/.exec(body.refresh_token)[1]);
      const older = cookies.includes(n) ? cookies.filter((of) => of < n) : [];
      return alive.has(n) ? ok({ access_token: token(n, 2), refresh_token: `rt${n}-2`, expires_in: 600 }, () => older.forEach((of) => jar.delete(of))) : { status: 400, said: { error: { code: "invalid_grant" } } };
    }
    return { status: 404, said: {} };
  };
  const make = () => ({ children: [], listeners: {}, hidden: true, value: "x", textContent: "", className: "", dataset: {}, style: {},
    classList: { add() {}, remove() {} }, appendChild(c) { return c; }, removeChild() {}, addEventListener(name, run) { this.listeners[name] = run; }, setAttribute() {}, focus() {}, removeAttribute() {} });
  let queue = Promise.resolve();
  const locks = { request: (name, run) => { const turn = queue.then(run); queue = turn.catch(() => {}); return turn; } };
  const load = (tab) => {
    const els = {}, left = [];
    const document = { getElementById: (id) => (els[id] ||= make()), createElement: make, querySelector: () => make(), querySelectorAll: () => [],
      documentElement: { lang: "en", dataset: { appSession: "1", ...(device ? { browserSignin: "1" } : {}) } } };
    els["ragon-i18n"] = Object.assign(make(), { textContent: "{}" });
    const location = { pathname: "/signin", search: "?reauth=1", replace(to) { left.push(to); }, reload() { left.push("reload"); } };
    const fetch = async (path, init) => {
      const answer = serve(init.method, path, init.headers || {}, init.body ? JSON.parse(init.body) : {}, [...jar]);
      const what = path.split("/").pop();
      if ((input.steps || []).some(([a, t, w], i) => a === "answer" && t === tab && w === what && !delivered.has(i))) await new Promise((go) => waiting.push({ tab, what, go }));
      if (answer.offline) throw new Error("network down");
      if (answer.jarChange) answer.jarChange();
      const said = JSON.stringify(answer.said);
      return { ok: answer.status < 400, status: answer.status, json: async () => JSON.parse(said), text: async () => said };
    };
    const sandbox = { document, localStorage, sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} }, fetch, location, history: { replaceState() {} }, console: { warn() {}, log() {} }, atob,
      navigator: { language: "en", locks }, URLSearchParams, Promise, JSON, Date, Object, Array, Error, String, Number, Math, setTimeout, clearTimeout, encodeURIComponent };
    sandbox.window = sandbox;
    vm.runInNewContext(input.deviceJs + "\n" + input.js, sandbox);
    return { els, left, sandbox };
  };
  const delivered = new Set();
  const tabs = { a: load("a"), b: load("b"), c: load("c") };
  await settle();
  const account = input.page === "account";
  let replaces;
  for (const [i, step] of input.steps.entries()) {
    const [who, act, what] = step;
    if (who === "answer") {
      const at = waiting.findIndex((w) => w.tab === act && w.what === what);
      if (at < 0) throw new Error("nothing to deliver: " + step);
      delivered.add(i);
      waiting.splice(at, 1)[0].go();
    } else if (who === "renew") {
      const s = JSON.parse(store["ragon.session"]);
      store["ragon.session"] = JSON.stringify({ ...s, access_token: token(input.stored, 2), refresh_token: `rt${input.stored}-2` });
    } else if (act === "replaces") replaces = tabs[who].sandbox.ragonDeviceSession.replaces(what, ["session"]);
    else if (act === "submit") tabs[who].els[account ? "signin" : "signin-form"].listeners.submit({ preventDefault() {} });
    else tabs[who].els[account ? "signout" : "do-logout"].listeners.click();
    await settle();
  }
  if (waiting.length) throw new Error("not delivered: " + waiting.map((w) => w.tab + " " + w.what));
  const held = account ? store["ragon.account.token"] : store["ragon.session"] && JSON.parse(store["ragon.session"]).access_token;
  const sorted = (set) => [...set].sort((x, y) => x - y);
  console.log(JSON.stringify({ held: held ? number(held) : null, refresh: JSON.parse(store["ragon.session"] || "{}").refresh_token || null, cookies: sorted(jar), alive: sorted(alive), node, replaces,
    said: Object.fromEntries(Object.entries(tabs).map(([name, tab]) => [name, tab.els[account ? "status" : "message"]?.textContent || ""])),
    left: Object.fromEntries(Object.entries(tabs).map(([name, tab]) => [name, tab.left])) }));
});
