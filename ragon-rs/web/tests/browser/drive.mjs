#!/usr/bin/env node
// Drives the shipped web pages in a real Chromium for tests/browser_real.rs.
//   node drive.mjs SCENARIO BASE_URL LOGIN_CODE [ARG ...]
// Prints one JSON object on stdout; exits non-zero (and prints the page's console) on failure.
// Playwright comes from RAGON_PLAYWRIGHT_DIR (a directory holding node_modules/playwright),
// default desktop/electron of this checkout.
import { createRequire } from "node:module";
import path from "node:path";
import { createHmac } from "node:crypto";
import { execFileSync } from "node:child_process";
import http from "node:http";
import https from "node:https";
import os from "node:os";
import fs from "node:fs";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = process.env.RAGON_PLAYWRIGHT_DIR || path.join(here, "..", "..", "..", "..", "desktop", "electron");
const { chromium } = createRequire(path.join(root, "package.json"))("playwright");

const [scenario, base, code, ...args] = process.argv.slice(2);
const log = [];

async function signedInAccount(page, user, password) {
  await page.goto(`${base}/login?code=${code}`);
  await page.goto(`${base}/account`);
  await page.fill("#username", user);
  await page.fill("#password", password);
  await page.press("#password", "Enter");
  await page.waitForSelector("#signed-in:not([hidden])", { timeout: 15000 });
}

const rows = (page, id) => page.locator(`#${id} tr`);

// The overlay's HTTPS front is external to ragon: it terminates TLS and forwards Host and Origin as the
// browser sent them. A throw-away certificate stands in for the overlay's; returns its port.
async function startFront(front) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "rg-front-"));
  process.on("exit", () => fs.rmSync(dir, { recursive: true, force: true }));
  execFileSync("openssl", ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "1", "-subj", `/CN=${front}`, "-addext", `subjectAltName=DNS:${front}`, "-keyout", path.join(dir, "k.pem"), "-out", path.join(dir, "c.pem")], { stdio: "ignore" });
  const server = https.createServer({ key: fs.readFileSync(path.join(dir, "k.pem")), cert: fs.readFileSync(path.join(dir, "c.pem")) }, (req, res) => {
    const upstream = http.request({ host: "127.0.0.1", port: new URL(base).port, path: req.url, method: req.method, headers: req.headers }, (answer) => {
      res.writeHead(answer.statusCode, answer.headers);
      answer.pipe(res);
    });
    req.pipe(upstream);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return server.address().port;
}

const scenarios = {
  // Row 65: revoke one session from the page, then all of them.
  async sessions(page) {
    const [user, password, seeded, mode, label] = args;
    await signedInAccount(page, user, password);
    const total = Number(seeded) + 1;
    await page.waitForFunction((n) => document.querySelectorAll("#sessions tr").length === n, total);
    // The row is chosen by the label the seeded session carries (its machine), not by position.
    const other = label ? rows(page, "sessions").filter({ has: page.getByRole("cell", { name: label, exact: true }) }) : rows(page, "sessions").filter({ hasNotText: "this browser" }).first();
    if (label && (await other.count()) !== 1) throw new Error(`expected one session row labelled ${label}, found ${await other.count()}`);
    // The id of the session the clicked row stands for is what the page sends in the DELETE.
    const sent = page.waitForRequest((r) => r.method() === "DELETE" && /\/account\/sessions\/[^/]+$/.test(new URL(r.url()).pathname));
    await other.locator("button").click();
    const revokedId = decodeURIComponent(new URL((await sent).url()).pathname.split("/").pop());
    await page.waitForFunction((n) => document.querySelectorAll("#sessions tr").length === n, total - 1);
    if (mode === "one") return { before: total, afterOne: total - 1, revokedId };
    await page.click("#revoke-all");
    await page.click("#revoke-all-confirm");
    // Every session ends, this browser's too: the page falls back to the sign-in form.
    await page.waitForSelector("#signin:not([hidden])", { timeout: 15000 });
    return { before: total, afterOne: total - 1 };
  },
  // Row 71: a clean browser asks the locked front page, then follows its link to the pairing form.
  async front(page) {
    const response = await page.goto(`${base}/`);
    if (response.status() !== 401) throw new Error(`front page status ${response.status()}`);
    const heading = (await page.textContent("h1")).trim();
    if (heading !== "Sign in to Ragon") throw new Error(`front page heading ${heading}`);
    if ((await page.getAttribute("html", "data-unpaired")) !== "1") throw new Error("front page is not the locked page");
    await page.click('a[href="/pair"]');
    await page.waitForSelector("#code");
    return { heading };
  },
  // Row 71: a device approval begun at /device goes through company sign-in at the provider, the
  // first-name screen, and back to /device, where the waiting code is approved. The provider's own
  // sign-in page is the test provider's front (accounts_upstream.py --company), reached through the
  // browser's route for the provider's address; every click is the shipped page's own control.
  async company(page, browser) {
    const [idp, deviceCode, name] = args;
    const context = page.context();
    page.on("response", async (r) => { if (new URL(r.url()).pathname.startsWith("/auth/enterprise")) log.push(`enterprise ${r.status()} ${r.url()} ${(await r.text().catch(() => "")).slice(0, 120)}`); });
    await context.route("https://idp.test/**", async (route) => {
      const asked = encodeURIComponent(route.request().url());
      const { location } = await (await fetch(`http://127.0.0.1:${idp}/authorize?url=${asked}`)).json();
      // The provider redirects to the web origin the accounts service was configured with; this
      // server listens on `base`, so the browser is sent to the same path there.
      const back = new URL(location);
      await route.fulfill({ status: 302, headers: { location: `${base}${back.pathname}${back.search}` } });
    });
    await page.goto(`${base}/device?user_code=${deviceCode}`);
    await page.waitForSelector("#company-box:not([hidden])", { timeout: 15000 });
    await page.click("#do-company");
    await page.waitForSelector("#first-name", { state: "visible", timeout: 15000 });
    await page.fill("#first-name", name);
    await page.click("#do-first");
    await page.waitForURL(`${base}/device`, { timeout: 15000 });
    await page.waitForSelector("#device-form", { state: "visible", timeout: 15000 });
    const shown = await page.inputValue("#user-code");
    if (shown.replace(/[^A-Za-z0-9]/g, "").toUpperCase() !== deviceCode.replace(/[^A-Za-z0-9]/g, "").toUpperCase()) throw new Error(`the form lost the code: ${shown}`);
    // The first press checks the request, the second approves it.
    await page.click("#do-approve");
    await page.waitForFunction(() => document.getElementById("request-info").textContent.length > 0, null, { timeout: 15000 });
    await page.click("#do-approve");
    await page.waitForFunction(() => /Approved/.test(document.getElementById("message").textContent), null, { timeout: 15000 });
    return { url: page.url(), shown };
  },
  // Row 67: the owner shows a pairing code on /devices, a second browser pairs with it through the
  // /pair form, the owner changes its scope and revokes it; the phone is signed out.
  async devices(page, browser) {
    await page.goto(`${base}/login?code=${code}`);
    await page.goto(`${base}/devices`);
    await page.click('form[action="/devices/pair"] button');
    await page.waitForFunction(() => /\b\d{4} \d{4}\b/.test(document.body.innerText));
    const pairing = (await page.innerText("body")).match(/\b(\d{4}) (\d{4})\b/).slice(1).join("");
    const phone = await (await browser.newContext()).newPage();
    await phone.goto(`${base}/pair`);
    await phone.fill("#code", pairing);
    await phone.fill("#name", "phone-one");
    await phone.click('button[type="submit"]');
    await phone.waitForURL(`${base}/`);
    const signedIn = await phone.goto(`${base}/`);
    if (signedIn.status() !== 200) throw new Error(`paired phone gets ${signedIn.status()}`);
    await page.goto(`${base}/devices`);
    const item = page.locator("li").filter({ hasText: "phone-one" });
    const before = await item.innerText();
    // The form posts and the server redirects back: wait for that navigation, not for any <li>.
    await Promise.all([page.waitForNavigation(), item.locator('form[action="/devices/scope"] button').click()]);
    const after = await page.locator("li").filter({ hasText: "phone-one" }).innerText();
    if (after === before) throw new Error("the scope button changed nothing on the page");
    await page.locator("li").filter({ hasText: "phone-one" }).locator('form[action="/devices/revoke"] button').click();
    await page.waitForFunction(() => ![...document.querySelectorAll("li")].some((l) => l.textContent.includes("phone-one")));
    const gone = await phone.goto(`${base}/`);
    if (gone.status() !== 401) throw new Error(`revoked phone still gets ${gone.status()}`);
    return { before, after };
  },
  // Row 65: delete the signed-in account by typing its username.
  async delete_self(page) {
    const [user, password] = args;
    await signedInAccount(page, user, password);
    await page.fill("#delete-confirm", user);
    await page.press("#delete-confirm", "Enter");
    await page.waitForSelector("#signin:not([hidden])", { timeout: 15000 });
    return { deleted: user };
  },
  // Row 66: mint a key; the page shows it once and lists it.
  async key_create(page) {
    const [user, password, name] = args;
    await signedInAccount(page, user, password);
    await page.fill("#key-name", name);
    await page.press("#key-name", "Enter");
    await page.waitForFunction(() => (document.querySelector("#key-value")?.textContent || "").length > 8);
    const key = (await page.textContent("#key-value")).trim();
    await page.waitForFunction((n) => [...document.querySelectorAll("#keys tr")].some((r) => r.textContent.includes(n)), name);
    return { key };
  },
  // Row 66: revoke that key from its row.
  async key_revoke(page) {
    const [user, password, name] = args;
    await signedInAccount(page, user, password);
    const row = rows(page, "keys").filter({ hasText: name }).first();
    await row.locator("button").click();
    await page.waitForFunction((n) => ![...document.querySelectorAll("#keys tr")].some((r) => r.textContent.includes(n)), name);
    return { revoked: name };
  },
  // Row 66: change the password, sign out, sign in again with the new one; usage renders.
  async password_and_usage(page) {
    const [user, oldPassword, newPassword, tokens] = args;
    await signedInAccount(page, user, oldPassword);
    const usage = await rows(page, "usage").first().textContent();
    if (!usage.includes(tokens)) throw new Error(`usage row lacks ${tokens}: ${usage}`);
    await page.fill("#pw-current", oldPassword);
    await page.fill("#pw-new", newPassword);
    await page.press("#pw-new", "Enter");
    await page.waitForFunction(() => (document.querySelector("#status")?.textContent || "").trim().length > 0 && !document.querySelector("#status").classList.contains("error"));
    await page.click("#signout");
    await page.waitForSelector("#signin:not([hidden])", { timeout: 15000 });
    await page.fill("#username", user);
    await page.fill("#password", newPassword);
    await page.press("#password", "Enter");
    await page.waitForSelector("#signed-in:not([hidden])", { timeout: 15000 });
    return { usage: usage.trim() };
  },
  // Audit row 75: a Telegram Mini App opens the locked front, shows its pairing code, the bot's
  // owner approves it through the real route, and the SAME open page reloads into the app without
  // anyone reloading it. args: bot token, telegram user id, front host name.
  async telegram(page, browser) {
    const [token, userId, front] = args;
    const authDate = Math.floor(Date.now() / 1000);
    const check = `auth_date=${authDate}\nuser={"id":${userId}}`;
    const secret = createHmac("sha256", "WebAppData").update(token).digest();
    const hash = createHmac("sha256", secret).update(check).digest("hex");
    const initData = `auth_date=${authDate}&user=${encodeURIComponent(`{"id":${userId}}`)}&hash=${hash}`;
    const response = await page.goto(`https://${front}/#tgWebAppData=${encodeURIComponent(initData)}&tgWebAppThemeParams=%7B%7D`);
    if (response.status() !== 401) throw new Error(`front status ${response.status()}`);
    await page.waitForFunction(() => (document.querySelector("main h1")?.textContent || "").includes("Approve this device"));
    const shown = (await page.textContent("main p")).trim();
    await page.evaluate(() => { window.__notReloaded = true; });
    // The bot's owner: a bridge session (what `ragon chat` holds) lists and approves the request.
    const { request } = createRequire(path.join(root, "package.json"))("playwright");
    const owner = await request.newContext();
    const login = await owner.get(`${base}/login?code=${code}&bridge=1`);
    if (!login.ok()) throw new Error(`bridge login ${login.status()}`);
    const listed = await (await owner.get(`${base}/api/telegram/pending-pairs`)).json();
    const pending = (listed.pending || []).find((p) => p.code === shown);
    if (!pending) throw new Error(`no pending request with code ${shown}: ${JSON.stringify(listed)}`);
    const approved = await owner.post(`${base}/api/telegram/pending-pairs/approve`, { headers: { Origin: base }, data: { id: pending.id } });
    if (!approved.ok()) throw new Error(`approve ${approved.status()}`);
    // Nothing else is done to the page: it must leave the locked front by itself.
    await page.waitForFunction(() => window.__notReloaded === undefined && document.documentElement.dataset.unpaired !== "1", null, { timeout: 20000 });
    const heading = ((await page.textContent("body")) || "").slice(0, 120);
    if (heading.includes("Approve this device")) throw new Error("page still shows the pairing code");
    const cookies = (await page.context().cookies()).map((c) => c.name);
    if (!cookies.includes("ragon_device")) throw new Error(`no device cookie: ${cookies}`);
    return { code: shown };
  },
  // Audit row 65: the production TypeScript request builder (restRequest.ts + generated/routes.ts,
  // transpiled as shipped) builds every request; Chromium sends them to the real server with the owner
  // cookie. A read, a path-parameter change, a bodyless DELETE and a refusal, each checked against
  // what the server answers. args: restRequest.ts, routes.ts, device id.
  async adminRest(page) {
    const [builderPath, routesPath, deviceId] = args;
    const ts = createRequire(path.join(root, "package.json"))("typescript");
    const out = fs.mkdtempSync(path.join(os.tmpdir(), "rg-admin-ts-"));
    process.on("exit", () => fs.rmSync(out, { recursive: true, force: true }));
    const emit = (file, name, fix) => {
      const js = ts.transpileModule(fs.readFileSync(file, "utf8"), { compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 } }).outputText;
      fs.writeFileSync(path.join(out, name), fix ? fix(js) : js);
    };
    emit(routesPath, "routes.mjs");
    emit(builderPath, "restRequest.mjs", (js) => js.replace(/from "\.\/generated\/routes"/, 'from "./routes.mjs"'));
    const { restRequest } = await import(path.join(out, "restRequest.mjs"));
    await page.goto(`${base}/login?code=${code}`);
    await page.goto(`${base}/healthz`);
    const send = async (call) => {
      const req = restRequest(call);
      return page.evaluate(async (r) => {
        const res = await fetch(r.url, { method: r.method, headers: r.headers, body: r.body, credentials: "same-origin" });
        return { status: res.status, text: await res.text() };
      }, req);
    };
    const listed = await send({ operation: "devices" });
    if (listed.status !== 200 || !listed.text.includes(deviceId)) throw new Error(`devices read ${listed.status}: ${listed.text.slice(0, 200)}`);
    const scoped = await send({ operation: "deviceScope", params: { id: deviceId }, inputs: { scope: "watch" } });
    if (scoped.status !== 200) throw new Error(`deviceScope ${scoped.status}: ${scoped.text.slice(0, 200)}`);
    const refused = await send({ operation: "revokeDevice", params: { id: deviceId }, confirmTarget: "not-this-device" });
    if (refused.status < 400) throw new Error(`a wrong confirmation target was accepted: ${refused.status}`);
    const stillThere = await send({ operation: "devices" });
    if (!stillThere.text.includes(deviceId)) throw new Error("the refused revoke still removed the device");
    const revoked = await send({ operation: "revokeDevice", params: { id: deviceId }, confirmTarget: deviceId });
    if (revoked.status !== 200) throw new Error(`revokeDevice ${revoked.status}: ${revoked.text.slice(0, 200)}`);
    return { listed: listed.status, scoped: scoped.status, refused: refused.status, revoked: revoked.status };
  },
};

// RAGON_CHROMIUM names a Chromium binary when the installed one is not the version Playwright expects.
// The Telegram scenario opens the HTTPS-front's name (port-less Host, as behind the overlay's front):
// Chromium maps that name to the test server's port.
const frontMap = scenario === "telegram" ? [`--host-resolver-rules=MAP ${args[2]} 127.0.0.1:${await startFront(args[2])}`, "--ignore-certificate-errors"] : [];
const browser = await chromium.launch({ headless: true, executablePath: process.env.RAGON_CHROMIUM || undefined, args: frontMap });
let status = 0;
try {
  const page = await browser.newPage();
  page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`));
  page.on("response", async (r) => { if (r.status() >= 400) log.push(`http ${r.status()} ${r.url()} ${(await r.text().catch(() => "")).slice(0, 160)}`); });
  page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`));
  const result = await scenarios[scenario](page, browser);
  process.stdout.write(`${JSON.stringify(result)}\n`);
} catch (error) {
  const seen = await browser.contexts().at(-1)?.pages().at(-1)?.innerText("body").catch(() => "");
  process.stderr.write(`${scenario} failed: ${error.message}\npage text: ${String(seen).slice(0, 400)}\n${log.join("\n")}\n`);
  status = 1;
} finally {
  await browser.close();
}
process.exit(status);
