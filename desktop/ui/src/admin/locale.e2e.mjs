// Run with node --test src/admin/locale.e2e.mjs from desktop/ui, with both UI and Electron development
// dependencies installed. A cold start with French chosen in Settings and an Italian browser, in the
// module-serving dev entry and in the built bundle: the populated Server page reads its event messages
// and numbers in French in both (module-scope labels are evaluated only after the table is in).
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { createServer as createHttpServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";
import { createRequire } from "node:module";
import { build, createServer } from "vite";

const { chromium } = createRequire(new URL("../../../electron/package.json", import.meta.url))("playwright");
const english = JSON.parse(await readFile(new URL("../../i18n/en.json", import.meta.url), "utf8"));
const shipped = JSON.parse(await readFile(new URL("../../i18n/fr.json", import.meta.url), "utf8"));
const keyOf = text => Object.keys(english).find(key => english[key] === text);
// The shipped French rows plus the ones this page needs, whatever the catalogue holds today.
const table = {
  ...shipped,
  "admin.area.server": shipped["admin.area.server"] || "Serveur",
  [keyOf("Server started")]: "Serveur démarré",
  [keyOf("Server ran out of memory")]: "Le serveur a manqué de mémoire",
};
const PRIMARY = "11111111-1111-4111-8111-111111111111";
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".png": "image/png", ".woff2": "font/woff2", ".svg": "image/svg+xml" };

let dev, devCache, bundle, bundleDir, browser;
before(async () => {
  devCache = await mkdtemp(join(tmpdir(), "admin-locale-dev-"));
  dev = await createServer({ cacheDir: devCache, server: { port: 0, hmr: false }, logLevel: "error" });
  await dev.listen();
  bundleDir = await mkdtemp(join(tmpdir(), "admin-locale-dist-"));
  await build({ logLevel: "error", build: { outDir: bundleDir, emptyOutDir: true } });
  bundle = createHttpServer(async (request, response) => {
    const path = normalize(decodeURIComponent(new URL(request.url, "http://x").pathname)).replace(/^\/+/, "") || "index.html";
    try {
      const body = await readFile(join(bundleDir, path));
      response.writeHead(200, { "content-type": TYPES[extname(path)] || "application/octet-stream" }).end(body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise(resolve => bundle.listen(0, "127.0.0.1", resolve));
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
});
after(async () => {
  await browser?.close();
  await dev?.close();
  await new Promise(resolve => bundle ? bundle.close(resolve) : resolve());
  for (const dir of [devCache, bundleDir]) if (dir) await rm(dir, { recursive: true, force: true });
});

function answer(message) {
  const ok = body => ({ status: 200, body });
  if (message.type === "admin/nodes") return ok({ primary: PRIMARY, nodes: [{ id: PRIMARY, name: "Primary" }] });
  if (message.type === "admin/catalogue") return ok({ actions: { "status": { risk: "read" }, "server.logs": { risk: "read" } } });
  if (message.type === "admin/run" && message.action === "status") {
    return ok({ ok: true, risk: "read", result: { ok: true, fields: { health: "ok", sessions: 1, tokens_per_sec: 1234.5, queue: 2 } } });
  }
  if (message.type === "admin/run" && message.action === "server.logs") {
    return ok({ ok: true, risk: "read", result: { ok: true, fields: { events: ["start", "oom"] } } });
  }
  return { status: 404, body: {} };
}

for (const entry of ["module-serving dev", "built"]) {
  test(`cold explicit French start renders the populated Server page in French (${entry} entry)`, async () => {
    const origin = entry === "built" ? `http://127.0.0.1:${bundle.address().port}` : new URL(dev.resolvedUrls.local[0]).origin;
    const context = await browser.newContext({ locale: "it-IT", bypassCSP: true });
    const page = await context.newPage();
    page.setDefaultTimeout(25000);
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    let tableServed = 0;
    try {
      await page.route("**/*", route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        // The French table: a JSON module in the dev entry, a chunk in the bundle.
        if (url.pathname === "/i18n/fr.json" || /^\/assets\/fr-[^/]+\.js$/.test(url.pathname)) {
          tableServed += 1;
          return route.fulfill({ contentType: "text/javascript", body: `export default ${JSON.stringify(table)};` });
        }
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "sample-account" } });
        if (url.pathname.startsWith("/api/admin/")) {
          const { status, body } = answer({ type: url.pathname.slice("/api/".length), ...request.postDataJSON() });
          return route.fulfill({ status, json: body });
        }
        if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
        return route.continue();
      });
      await page.addInitScript(() => {
        window.ragonWindowType = "web";
        localStorage.setItem("ragon.language", "fr");
        localStorage.setItem("ragon.account.token", "sample-session");
        localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
        window.electronBridge = { async sendMessageFromView(message) {
          if (message.type === "prefs/read") return { welcomed: true };
          if (message.type === "account/state") return { reachable: true, accounts: true, signedIn: true, user: "sample-account",
            role: "admin", local: false, apiKey: false, lang: "fr", text: {} };
          if (message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
          }
        } };
      });
      await page.goto(origin);
      assert.deepEqual(await page.evaluate(() => navigator.languages), ["it-IT"]);
      // The app's own mode button (outside Admin's tables) or Admin's translated one.
      await page.getByRole("button", { name: new RegExp(`^(Admin|${table["mode.admin"]})$`) }).first().click();
      await page.getByRole("button", { name: table["admin.area.server"], exact: true }).click();
      await page.getByText("Serveur démarré").waitFor();
      const shell = page.locator(".admin-shell");
      assert.equal(await page.evaluate(() => document.documentElement.lang), "fr");
      const text = await shell.innerText();
      assert.match(text, /Serveur démarré\s+Le serveur a manqué de mémoire/);
      assert.ok(text.includes("1 234,5"), "throughput in French grouping and decimals");
      assert.ok(!/Server started|Server ran out of memory|1,234\.5/.test(text), "no English event or number left");
      assert.equal(tableServed, 1);
      assert.deepEqual(errors, []);
    } finally {
      await context.close();
    }
  });
}
