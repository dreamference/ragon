// Runs ragon web's static/bridge.js in Node's `vm` as a Telegram Mini App page, with a `fetch`
// that talks real HTTP to a real `ragon web` server: it sends the page's Host and Origin, keeps a
// cookie jar from Set-Cookie and sends it back, as a browser does (tests/server.rs,
// a_mini_app_page_pairs_and_launches_over_real_http). Arguments: bridge.js, port, front host,
// initData, location search, and expected outcome ("connected" or "refused"). Prints one JSON record on the last line.
const vm = require("vm");
const fs = require("fs");
const http = require("http");
const [source, port, host, initData, search, expected] = [
  fs.readFileSync(process.argv[2], "utf8"),
  Number(process.argv[3]),
  process.argv[4],
  process.argv[5],
  process.argv[6],
  process.argv[7],
];
const origin = `https://${host}`;
const jar = new Map();
const record = { fetches: [], sockets: 0, body: null, openTarget: null, jar: [] };

function fetch(url, init = {}) {
  return new Promise((resolve, reject) => {
    const headers = { Host: host, Origin: origin, ...(init.headers || {}) };
    if (jar.size) headers.Cookie = [...jar].map(([k, v]) => `${k}=${v}`).join("; ");
    const body = init.body === undefined ? null : Buffer.from(init.body);
    if (body) headers["Content-Length"] = body.length;
    const req = http.request(
      { host: "127.0.0.1", port, path: url, method: init.method || "GET", headers },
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
          });
          const text = Buffer.concat(chunks).toString("utf8");
          resolve({ status: res.statusCode, json: () => Promise.resolve(JSON.parse(text)) });
        });
      },
    );
    req.on("error", reject);
    if (body) req.write(body);
    req.end();
  });
}

const documentElement = { dataset: { unpaired: "1" }, style: { setProperty() {} } };
const document = {
  documentElement,
  body: { textContent: "x", append(...nodes) { record.body = nodes.map((n) => n.children.map((c) => c.textContent).join(" | ")).join(" "); } },
  addEventListener() {},
  createElement() { const n = { children: [], textContent: "", style: {}, append(...c) { n.children.push(...c); } }; return n; },
};
const hash = `#tgWebAppData=${encodeURIComponent(initData)}&tgWebAppThemeParams=%7B%7D`;
const window = {
  __ragonPollMs: 20,
  location: { hash, pathname: "/", search, protocol: "https:", host },
  history: { replaceState(_s, _t, url) { const q = url.indexOf("?"); window.location.search = q === -1 ? "" : url.slice(q); } },
  sessionStorage: { getItem: () => null, setItem() {} },
  localStorage: { getItem: () => null },
  matchMedia: () => ({ matches: false, addEventListener() {} }),
  TelegramWebviewProxy: { postEvent() {} },
  addEventListener() {},
  dispatchEvent() {},
  fetch,
};
class WebSocket { constructor() { record.sockets++; this.readyState = 0; } addEventListener() {} send() {} }
WebSocket.OPEN = 1;
const context = {
  ...window, window, document, WebSocket, URLSearchParams, JSON, Promise, setTimeout, encodeURIComponent,
  MessageEvent: class { constructor(_t, init) { Object.assign(this, init); } }, Number, Boolean, parseInt,
  fetch,
};
context.window = context;
context.history = window.history;
context.location = window.location;
vm.createContext(context);
vm.runInContext(source, context);
context.electronBridge.sendMessageFromView({ hello: 1 });
const finish = () => {
  record.openTarget = typeof context.electronBridge.openTarget === "function" ? context.electronBridge.openTarget() : null;
  record.jar = [...jar.keys()];
  console.log(JSON.stringify(record));
  process.exit(0);
};
// A pairing code is an intermediate screen. The page has finished only when the
// approved launch opens its socket or the refused launch renders the server's reason.
const deadline = setTimeout(() => {
  console.error("Mini App did not reach its expected page state before the deadline");
  process.exit(1);
}, 20000);
const tick = setInterval(() => {
  const done = expected === "refused"
    ? record.body !== null && record.body.includes("not paired")
    : record.sockets > 0;
  if (done) {
    clearInterval(tick);
    clearTimeout(deadline);
    finish();
  }
}, 20);
