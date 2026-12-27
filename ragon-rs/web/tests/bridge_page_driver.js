// Runs ragon web's static/bridge.js in Node's `vm` as a Telegram Mini App page, with a `fetch`
// that talks real HTTP to a real `ragon web` server: it sends the page's Host and Origin, keeps a
// cookie jar from Set-Cookie and sends it back, as a browser does (tests/server.rs,
// a_mini_app_page_checks_its_launch_over_real_http). Arguments: bridge.js, port, front host,
// initData, location search, the signed-in cookie ("" when signed out) and the expected outcome
// ("connected", "refused" or "signedout"). Prints one JSON record on the last line.
const vm = require("vm");
const fs = require("fs");
const http = require("http");
const [source, port, host, initData, search, cookie, expected] = [
  fs.readFileSync(process.argv[2], "utf8"),
  Number(process.argv[3]),
  process.argv[4],
  process.argv[5],
  process.argv[6],
  process.argv[7],
  process.argv[8],
];
const origin = `https://${host}`;
const jar = new Map();
if (cookie) {
  const eq = cookie.indexOf("=");
  jar.set(cookie.slice(0, eq), cookie.slice(eq + 1));
}
const record = { fetches: [], sockets: 0, socketUrls: [], upgraded: 0, socketRefused: [], body: null, openTarget: null, jar: [] };

function fetch(url, init = {}) {
  return new Promise((resolve, reject) => {
    const headers = { Host: host, Origin: origin, ...Object.fromEntries(new Headers(init.headers)) };
    // A browser sends the cookie jar unless the page asked for credentials: "omit".
    if (jar.size && init.credentials !== "omit") headers.Cookie = [...jar].map(([k, v]) => `${k}=${v}`).join("; ");
    const body = init.body === undefined ? null : Buffer.from(init.body);
    if (body) headers["Content-Length"] = body.length;
    const req = http.request(
      { host: "localhost", family: 4, port, path: url, method: init.method || "GET", headers },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => {
          const cookies = res.headers["set-cookie"] || [];
          for (const line of cookies) {
            const [pair] = line.split(";");
            const eq = pair.indexOf("=");
            jar.set(pair.slice(0, eq), pair.slice(eq + 1));
          }
          record.fetches.push({
            method: init.method || "GET",
            url,
            status: res.statusCode,
            setCookie: cookies.length > 0,
            sentCookie: Boolean(headers.Cookie),
            at: Date.now(),
          });
          const text = Buffer.concat(chunks).toString("utf8");
          resolve({ ok: res.statusCode >= 200 && res.statusCode < 300, status: res.statusCode, text: async () => text, json: () => Promise.resolve(JSON.parse(text)) });
        });
      },
    );
    req.on("error", reject);
    if (body) req.write(body);
    req.end();
  });
}

const documentElement = { dataset: {}, style: { setProperty() {} } };
const document = {
  documentElement,
  body: { textContent: "x", append(...nodes) { record.body = nodes.map((n) => n.children.map((c) => c.textContent).join(" | ")).join(" "); } },
  addEventListener() {},
  createElement() { const n = { children: [], textContent: "", style: {}, append(...c) { n.children.push(...c); } }; return n; },
};
const hash = expected === "public" ? "" : `#tgWebAppData=${encodeURIComponent(initData)}&tgWebAppThemeParams=%7B%7D`;
const window = {
  __ragonPollMs: 20,
  location: { href: origin + "/", origin, hash, pathname: "/", search, protocol: "https:", host },
  history: { replaceState(_s, _t, url) { const q = url.indexOf("?"); window.location.search = q === -1 ? "" : url.slice(q); } },
  sessionStorage: { getItem: () => null, setItem() {} },
  localStorage: { getItem: () => null },
  matchMedia: () => ({ matches: false, addEventListener() {} }),
  TelegramWebviewProxy: { postEvent() {} },
  addEventListener() {},
  dispatchEvent() {},
  fetch,
};
// A WebSocket that performs the real upgrade handshake against the server, with the page's Host and
// Origin and the cookie jar, as a browser does for a same-origin socket.
class WebSocket {
  constructor(url, protocols) {
    this.readyState = 0;
    this.listeners = {};
    record.sockets++;
    record.socketUrls.push(url);
    const path = new URL(url).pathname;
    const headers = {
      Host: host,
      Origin: origin,
      Connection: "Upgrade",
      Upgrade: "websocket",
      "Sec-WebSocket-Version": "13",
      "Sec-WebSocket-Key": require("crypto").randomBytes(16).toString("base64"),
    };
    if (protocols?.length) headers["Sec-WebSocket-Protocol"] = protocols.join(", ");
    if (jar.size) headers.Cookie = [...jar].map(([k, v]) => `${k}=${v}`).join("; ");
    const req = http.request({ host: "localhost", family: 4, port, path, headers });
    req.on("upgrade", (_res, socket) => {
      record.upgraded++;
      this.readyState = 1;
      this.raw = socket;
      socket.on("error", () => {});
      socket.on("close", () => { this.readyState = 3; });
    });
    req.on("response", (res) => { record.socketRefused.push(res.statusCode); res.resume(); });
    req.on("error", () => {});
    req.end();
  }
  addEventListener(name, fn) { (this.listeners[name] ||= []).push(fn); }
  send() {}
}
WebSocket.OPEN = 1;
const context = {
  ...window, window, document, WebSocket, URL, Headers, URLSearchParams, JSON, Promise, setTimeout, encodeURIComponent,
  MessageEvent: class { constructor(_t, init) { Object.assign(this, init); } }, Number, Boolean, parseInt,
  fetch,
};
context.window = context;
context.history = window.history;
context.location = window.location;
vm.createContext(context);
async function openPage() {
  const script = expected === "public" ? await (await fetch("/bridge.js")).text() : source;
  vm.runInContext(script, context);
  context.electronBridge.sendMessageFromView({ hello: 1 });
}
openPage().catch(() => { console.error("Could not start the served browser bridge"); process.exit(1); });
const finish = () => {
  record.openTarget = typeof context.electronBridge.openTarget === "function" ? context.electronBridge.openTarget() : null;
  record.jar = [...jar.keys()];
  console.log(JSON.stringify(record));
  process.exit(0);
};
// The page has finished only when the checked launch opens its socket, the refused launch renders
// the server's reason, or the signed-out launch has been answered 401 and left the form alone.
const deadline = setTimeout(() => {
  console.error("Mini App did not reach its expected page state before the deadline");
  process.exit(1);
}, 20000);
const lastFetchAt = () => record.fetches.length ? record.fetches[record.fetches.length - 1].at : Date.now();
const tick = setInterval(async () => {
  const done = expected === "refused"
    ? record.body !== null && record.body.includes("not paired")
    : expected === "signedout"
      ? record.fetches.length > 0 && Date.now() - lastFetchAt() > 300
      : record.upgraded > 0 || record.socketRefused.length > 0;
  if (done) {
    clearInterval(tick);
    clearTimeout(deadline);
    if (expected === "public") {
      const result = await context.fetch("/auth/logout", { method: "POST" });
      record.logout = result.status;
    }
    finish();
  }
}, 20);
